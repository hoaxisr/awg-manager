<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import { page } from '$app/stores';
	import { goto } from '$app/navigation';
	import { system, edit, type SystemInfo, type Tunnel } from '$lib/api/tunnels';
	import { ApiError } from '$lib/api/core';
	import { tunnels } from '$lib/stores/tunnels';
	import { notifications } from '$lib/stores/notifications';
	import { EmptyState, LoadError, LoadingSpinner, PageContainer } from '$lib/components/layout';
	import { BackLink, LeaveGuard, Tabs } from '$lib/components/ui';
	import { ASCEditor } from '$lib/components/asc';
	import { ReplaceTunnelConfigModal, TunnelEditHeader } from '$lib/components/tunnels';
	import TunnelPageTitle from '$lib/components/tunnels/TunnelPageTitle.svelte';
	import TunnelBasicForm from '$lib/components/tunnels/edit/TunnelBasicForm.svelte';
	import TunnelRoutingForm from '$lib/components/tunnels/edit/TunnelRoutingForm.svelte';
	import TunnelCheckForm from '$lib/components/tunnels/edit/TunnelCheckForm.svelte';
	import RouterMtu from '$lib/components/tunnels/edit/RouterMtu.svelte';
	import CheckLog from '$lib/components/tunnels/edit/CheckLog.svelte';
	import TunnelTraffic from '$lib/components/tunnels/edit/TunnelTraffic.svelte';
	import TunnelStatusPanel from '$lib/components/tunnels/edit/TunnelStatusPanel.svelte';
	import { editBody, errorTab, formErrors, formOf, type CardTab, type TunnelForm, type TunnelFormErrors } from '$lib/components/tunnels/edit/model';
	import { isDirty, mergeForm } from '$lib/utils/formDraft';
	import { backendLabel, supportsAwg3 } from '$lib/utils/backendAvailability';
	import { notifyFailure } from '$lib/utils/failure';
	import { m } from '$lib/i18n';
	import { fromStore } from 'svelte/store';
	import { isPhobos } from '$lib/components/tunnels/phobos/api';
	import { PhobosCard } from '$lib/components/tunnels/phobos/card.svelte';
	import PhobosSettings from '$lib/components/tunnels/phobos/Settings.svelte';
	import PhobosTrouble from '$lib/components/tunnels/phobos/Trouble.svelte';
	import { phobosComponent, phobosState } from '$lib/components/tunnels/phobos/state.svelte';

	const tunnelId = $derived($page.params.id ?? '');
	const list = $derived($tunnels.data ?? []);
	const tunnel = $derived(list.find((t) => t.id === tunnelId));

	/** Туннель, по которому заполнена форма. */
	let shownId = $state('');
	/** Поля, какими они пришли с ядра: от них считаются правки. */
	let base = $state<TunnelForm | null>(null);
	let form = $state<TunnelForm | null>(null);
	/** Сохранить уже пробовали: с этого момента ошибки видны у полей. */
	let attempted = $state(false);
	let saving = $state(false);
	/** Отказ ядра на последнее сохранение. */
	let refused = $state('');
	let replaceOpen = $state(false);
	let activeTab = $state<CardTab>('basic');
	let info = $state<SystemInfo | null>(null);
	/** Для какого id список перечитан и туннеля в нём можно не ждать. */
	let confirmed = $state('');

	const ready = $derived(!!tunnel && !!form && shownId === tunnel.id);
	const coreDirty = $derived(ready && isDirty(form!, base!));

	// Туннель PhobosWG: вместо полей AWG — параметры компонента. У прочих к компоненту не обращаются.
	const phobos = $derived(!!tunnel && isPhobos(tunnel));
	const component = phobosComponent();
	const moduleState = fromStore(phobosState);
	const phobosData = $derived(phobos && component.current === 'running' ? moduleState.current.data : null);
	const card = new PhobosCard();
	const row = $derived(phobosData?.tunnels.find((r) => r.id === tunnelId) ?? null);
	$effect(() => {
		const next = row;
		untrack(() => card.sync(next));
	});

	const dirty = $derived(coreDirty || (ready && phobos && card.dirty));
	/** Отказ компонента о сервере — у поля сервера на «Основном». */
	const errors: TunnelFormErrors = $derived({
		...(attempted && ready ? formErrors(form!, base!) : {}),
		...(card.refused?.field === 'server' ? { endpoint: [card.refused.text] } : {}),
	});

	const tabs = $derived([
		{ id: 'basic', label: m.tunnel_detail_tab_basic() },
		{ id: 'obfuscation', label: m.tunnel_detail_tab_obfuscation() },
		{ id: 'routing', label: m.tunnel_detail_tab_routing() },
		{ id: 'check', label: m.tunnel_card_tab_check() },
	]);

	// NativeWG есть только на прошивке с ASC 3.x. Ядерному модулю поля 3.x — с его версии;
	// уже заданные видны всегда.
	const awg3 = $derived(
		!!tunnel &&
			(tunnel.backend === 'nativewg' ||
				supportsAwg3(info?.backends.kernel.loadedVersion ?? info?.backends.kernel.diskVersion ?? undefined) ||
				!!tunnel.interface.awg.headerProtectionKey ||
				!!tunnel.interface.awg.contentPaddingAddition ||
				!!tunnel.interface.awg.rekeyAfterTime),
	);

	function seed(t: Tunnel): void {
		shownId = t.id;
		base = formOf(t);
		form = { ...base };
		attempted = false;
		refused = '';
	}

	// Свежие данные не затирают ввод: обновляются только нетронутые поля.
	$effect(() => {
		const t = tunnel;
		if (!t) return;
		untrack(() => {
			if (shownId !== t.id) return seed(t);
			mergeForm(form!, base!, formOf(t));
			// У средств Keenetic настройки нет: правка, сделанная до перевода, уехать не должна.
			if (t.backend === 'nativewg') form!.defaultRoute = base!.defaultRoute;
		});
	});

	// Туннеля может не быть только в старом снимке списка (его только что создали).
	$effect(() => {
		const id = tunnelId;
		untrack(() => {
			if (tunnels.peek().data?.some((t) => t.id === id)) confirmed = id;
			else void tunnels.refetch().then(() => (confirmed = id));
		});
	});

	onMount(() => {
		// Без сведений о системе карточка работает: скрыты лишь незаданные поля AWG 3.x.
		system().then((s) => (info = s)).catch(() => null);
	});

	async function save(): Promise<void> {
		if (!tunnel || !form || !base || saving || !dirty) return;
		attempted = true;
		const bad = formErrors(form, base);
		if (Object.keys(bad).length > 0) {
			activeTab = errorTab(bad);
			notifications.error(m.tunnel_edit_fix_errors());
			return;
		}
		const { id, name } = tunnel;
		const sent = { ...form };
		const coreSent = coreDirty;
		saving = true;
		refused = '';
		try {
			if (coreSent) {
				await edit(id, editBody(form, base, tunnel));
				if (shownId !== id) return;
				// Отправленное стало основой; ключи в форме не держим. Набранное во время запроса остаётся.
				if (form.privateKey === sent.privateKey) form.privateKey = '';
				if (form.presharedKey === sent.presharedKey) form.presharedKey = '';
				if (form.pskRemove === sent.pskRemove) form.pskRemove = false;
				base = { ...sent, privateKey: '', presharedKey: '', pskRemove: false };
				attempted = false;
			}
			// Туннель уже сохранён, а компонент отказал: сказать, что именно не сохранено; правки компонента остаются.
			if (phobos && card.dirty && !(await card.save(sent.endpoint))) {
				const { field, text } = card.refused!;
				activeTab = field === 'server' ? 'basic' : 'obfuscation';
				refused = coreSent ? m.m_phobos_saved_tunnel_only({ reason: text }) : m.m_phobos_not_saved({ reason: text });
			} else notifications.success(m.tunnel_detail_saved());
			if (coreSent) await tunnels.refetch();
		} catch (e) {
			if (e instanceof ApiError) refused = e.message;
			else notifyFailure((reason) => m.tunnel_save_failed({ name, reason }), e);
		} finally {
			saving = false;
		}
	}

	function discard(): void {
		form = { ...base! };
		card.discard();
	}

	async function replaced(): Promise<void> {
		await tunnels.refetch();
		if (tunnel) seed(tunnel);
	}

	function deleted(): void {
		// Правки удалённого туннеля не нужны: без вопроса.
		if (base) form = { ...base };
		card.discard();
		void goto('/tunnels');
	}

	function handleKeydown(e: KeyboardEvent): void {
		if ((e.ctrlKey || e.metaKey) && e.key === 's') {
			e.preventDefault();
			void save();
		}
	}
</script>

<svelte:window onkeydown={handleKeydown} />

<TunnelPageTitle name={tunnel?.name} />

{#if ready && tunnel && form}
	<PageContainer width="narrow">
		<TunnelEditHeader
			tunnelName={tunnel.name}
			description={[backendLabel(tunnel.backend), tunnel.link?.ndms].filter(Boolean).join(' · ')}
			{dirty}
			{saving}
			error={refused}
			onReplace={tunnel.relayPort === undefined ? () => (replaceOpen = true) : undefined}
			onSave={() => void save()}
		/>

		<TunnelStatusPanel {tunnel} {info} ondeleted={deleted} />
		{#if tunnel.routerMtu}<RouterMtu {tunnel} mtu={tunnel.routerMtu} />{/if}
		{#if phobos && tunnel.enabled && component.current !== 'unknown'}
			<PhobosTrouble component={component.current} state={phobosData} {row} onsetkey={() => (activeTab = 'obfuscation')} />
		{/if}
		<TunnelTraffic id={tunnel.id} />

		<Tabs {tabs} active={activeTab} onchange={(id) => (activeTab = id as CardTab)} urlParam="tab" defaultTab="basic" />

		<div class="tab-content">
			{#if activeTab === 'basic'}
				<TunnelBasicForm {tunnel} bind:form {errors} onsubmit={() => void save()} />
			{:else if activeTab === 'obfuscation'}
				<div class="tab-form">
					{#if phobos}
						<PhobosSettings {card} component={component.current} noticed={tunnel.enabled} />
					{:else}
						<ASCEditor bind:params={form} extended {awg3} {errors} />
					{/if}
				</div>
			{:else if activeTab === 'routing'}
				<TunnelRoutingForm {tunnel} {list} bind:form />
			{:else if activeTab === 'check'}
				<TunnelCheckForm bind:form {errors} target={(form.checkMethod === 'icmp') === (tunnel.check.settings.method === 'icmp') ? tunnel.check.target : ''} />
				{#key tunnel.id}<CheckLog id={tunnel.id} enabled={tunnel.check.settings.enabled} />{/key}
			{/if}
		</div>
	</PageContainer>

	<ReplaceTunnelConfigModal
		open={replaceOpen}
		{tunnel}
		{dirty}
		onclose={() => (replaceOpen = false)}
		onreplaced={() => void replaced()}
	/>
{:else if !tunnel && confirmed === tunnelId}
	<PageContainer width="narrow">
		<div class="load-failed">
			<div><BackLink href="/tunnels" /></div>
			{#if $tunnels.error}
				<LoadError title={m.tunnel_detail_load_failed()} error={$tunnels.error} onretry={() => tunnels.refetch()} />
			{:else}
				<EmptyState title={m.tunnel_card_missing()}>
					{#snippet action()}
						<a class="kv-link" href="/tunnels">{m.tunnels_back_to_list()}</a>
					{/snippet}
				</EmptyState>
			{/if}
		</div>
	</PageContainer>
{:else}
	<PageContainer width="narrow">
		<div class="flex flex-col items-center gap-4 p-12">
			<LoadingSpinner size="lg" message={m.tunnels_loading()} />
		</div>
	</PageContainer>
{/if}

<LeaveGuard
	{dirty}
	text={m.editor_discard_message()}
	cancelLabel={m.routing_page_stay()}
	ondiscard={discard}
/>

<style>
	.load-failed {
		display: flex;
		flex-direction: column;
		gap: 16px;
	}
</style>
