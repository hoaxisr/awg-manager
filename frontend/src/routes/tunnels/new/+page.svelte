<script lang="ts">
	import { onDestroy, onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/stores';
	import { BODY_MAX, create, system, type SystemInfo, type TunnelCreate } from '$lib/api/tunnels';
	import { ApiError } from '$lib/api/core';
	import { tunnels } from '$lib/stores/tunnels';
	import { notifications } from '$lib/stores/notifications';
	import { PageContainer, PageHeader } from '$lib/components/layout';
	import { Button, Dropdown, Input } from '$lib/components/ui';
	import TunnelConfigImportPanel, {
		type TunnelImportTab
	} from '$lib/components/tunnels/TunnelConfigImportPanel.svelte';
	import { takeHandedOver } from '$lib/utils/confFile';
	import { decodeVpnLink, isVpnLink, vpnLinkUnsupportedPortalReason } from '$lib/utils/vpnlink';
	import { autoBackend, backendLabel, backendUnavailable, type TunnelBackend } from '$lib/utils/backendAvailability';
	import { failureText, notifyFailure } from '$lib/utils/failure';
	import { tunnelNameError } from '$lib/utils/tunnelName';
	import { m, uiText, type UiText } from '$lib/i18n';
	import { phobosKind } from '$lib/components/tunnels/phobos/detect';
	import { PhobosImport } from '$lib/components/tunnels/phobos/import.svelte';
	import ImportNote from '$lib/components/tunnels/phobos/ImportNote.svelte';
	import { phobosComponent } from '$lib/components/tunnels/phobos/state.svelte';

	const tab = $page.url.searchParams.get('tab');

	let activeTab = $state<TunnelImportTab>(tab === 'paste' ? 'paste' : tab === 'vpn' || tab === 'link' ? 'vpn' : 'file');
	const dropped = takeHandedOver();
	let importContent = $state(dropped?.content ?? '');
	let name = $state(dropped?.name ?? '');
	let vpnPasteInput = $state('');
	let linkPreview = $state('');
	/** Вид, выбранный руками; null — решает панель. */
	let picked = $state<TunnelBackend | null>(null);
	let info = $state<SystemInfo | null>(null);
	let busy = $state(false);
	/** Почему не добавлен: отказ ядра или самой формы. */
	let refused = $state<UiText>('');
	let left = false;
	onDestroy(() => (left = true));

	// Ответ ждёт и «Добавить»: вид ядро само не выбирает.
	let infoReady: Promise<unknown> = Promise.resolve();
	onMount(() => {
		infoReady = system().then((s) => (info = s)).catch(() => null);
	});

	// Ссылку и файл PhobosWG разбирает компонент; вид туннеля тогда не выбирают.
	const kind = $derived(phobosKind(importContent));
	const phobos = new PhobosImport();
	const component = phobosComponent();
	/** Без компонента запрос не уйдёт; пока список компонентов не пришёл — ответит сам запрос. */
	const missing = $derived(!!kind && ['absent', 'down', 'starting'].includes(component.current));
	$effect(() => {
		void importContent;
		phobos.clear();
	});

	/** Ушли со страницы, пока шёл запрос, — обратно не тащим. */
	async function opened(id: string | null): Promise<void> {
		if (id && !left) await goto(`/tunnels/${id}`);
		else if (left && phobos.error) notifications.error(m.tunnel_import_failed({ reason: phobos.error }));
	}

	const nameError = $derived(tunnelNameError(name.trim()));
	const nativewgOff = $derived(backendUnavailable('nativewg', info));
	const kernelOff = $derived(backendUnavailable('kernel', info));
	const canPick = $derived(info !== null && !nativewgOff && !kernelOff);
	const nothing = $derived(!!nativewgOff && !!kernelOff);
	const off = $derived(
		(['nativewg', 'kernel'] as const)
			.map((backend) => ({ backend, reason: backend === 'nativewg' ? nativewgOff : kernelOff }))
			.filter((x) => x.reason),
	);
	const backend = $derived<TunnelBackend>((canPick && picked) || autoBackend(info));

	async function add(): Promise<void> {
		if (busy || nameError) return;
		if (kind) {
			if (!missing) await opened(await phobos.submit(kind, importContent.trim(), name.trim()));
			return;
		}
		if (nothing) return;
		let content = importContent.trim();
		if (!content) {
			refused = () => m.tunnel_edit_new_paste_any();
			return;
		}
		let title = name.trim();
		if (isVpnLink(content)) {
			const unsupported = vpnLinkUnsupportedPortalReason(content);
			if (unsupported) {
				refused = unsupported;
				return;
			}
			try {
				const link = decodeVpnLink(content);
				content = link.config;
				title ||= link.name;
			} catch (e) {
				refused = () => failureText(m.tunnel_edit_new_vpn_decode_error(), e);
				return;
			}
		}
		title ||= m.tunnel_new_default_name();

		busy = true;
		refused = '';
		await infoReady;
		const body: TunnelCreate = {
			name: title,
			enabled: true,
			backend,
			// У nativewg маршрут по умолчанию ядро запрещает.
			defaultRoute: backend === 'kernel',
			wan: 'auto',
			conf: content,
		};
		if (new Blob([JSON.stringify(body)]).size > BODY_MAX) {
			refused = () => m.tunnel_new_conf_too_large();
			busy = false;
			return;
		}
		try {
			const { id } = await create(body);
			notifications.success(m.tunnel_added_on({ name: title }));
			await tunnels.refetch();
			// Ушли со страницы, пока шёл запрос, — обратно не тащим.
			if (!left) void goto(`/tunnels/${id}`);
		} catch (e) {
			busy = false;
			// Отказ ядра — его словами; оборванный запрос мог туннель и добавить.
			const known = e instanceof ApiError;
			if (left) notifyFailure((reason) => (known ? m.tunnel_import_failed({ reason }) : m.tunnel_new_add_unknown()), e);
			else refused = known ? e.message : () => m.tunnel_new_add_unknown();
		}
	}
</script>

<svelte:head>
	<title>{m.tunnel_edit_new_page_title()}</title>
</svelte:head>

<PageContainer width="narrow">
	<PageHeader title={m.tunnel_edit_new_heading()} description={m.tunnel_edit_new_supported_hint()} backTo="/tunnels" />

	<form
		onsubmit={(e) => {
			e.preventDefault();
			void add();
		}}
	>
		<section class="kv-section">
			<h2 class="kv-title">{m.tunnel_new_conf_title()}</h2>
			<TunnelConfigImportPanel
				bind:importContent
				bind:activeTab
				bind:vpnPasteInput
				bind:linkPreview
				urlParam="tab"
				onfileloaded={(conf) => (name ||= conf.name)}
				onregularconfig={(meta) => (name ||= meta.suggestedName ?? '')}
			/>
			{#if kind}
				<ImportNote {phobos} component={component.current} onaccept={async () => void opened(await phobos.accept())} />
			{/if}
		</section>

		<section class="kv-section">
			<h2 class="kv-title">{m.tunnel_new_tunnel_title()}</h2>
			<div class="kv-fields">
				<Input
					id="import-name"
					label={m.tunnel_edit_name_label()}
					placeholder={m.tunnel_edit_name_placeholder()}
					error={nameError}
					fullWidth
					bind:value={name}
				/>
				{#if kind}
					<div class="kv-row">
						<span class="kv-label">{m.tunnel_edit_kind()}</span>
						<span class="kv-value">PhobosWG</span>
					</div>
					<p class="kv-desc">{m.m_phobos_note()}</p>
				{:else if canPick}
					<Dropdown
						label={m.tunnel_edit_kind()}
						value={backend}
						options={[
							{ value: 'nativewg', label: backendLabel('nativewg') },
							{ value: 'kernel', label: backendLabel('kernel') },
						]}
						hint={(backend === 'nativewg' ? m.tunnel_edit_backend_nativewg_desc() : m.tunnel_edit_backend_kernel_desc()) +
							(picked ? '' : ` ${m.tunnel_edit_kind_auto()}.`)}
						fullWidth
						onchange={(v) => (picked = v as TunnelBackend)}
					/>
					<p class="kv-desc">{backend === 'kernel' ? m.tunnel_new_kind_final_kernel() : m.tunnel_new_kind_final()}</p>
				{/if}
				{#each kind ? [] : off as x (x.backend)}
					<p class="kv-desc">{m.tunnel_edit_kind_unavailable({ name: backendLabel(x.backend), reason: x.reason })}</p>
				{/each}
			</div>
		</section>

		{#if refused}
			<p class="refused" role="alert">{uiText(refused)}</p>
		{/if}
		<Button variant="primary" size="md" type="submit" disabled={!!nameError || (kind ? missing : nothing) || !importContent.trim()} loading={busy || phobos.busy}>
			{m.tunnel_edit_add_button()}
		</Button>
	</form>
</PageContainer>

<style>
	.refused {
		margin: 0 0 12px;
		font-size: 13px;
		color: var(--color-error);
		overflow-wrap: anywhere;
	}
</style>
