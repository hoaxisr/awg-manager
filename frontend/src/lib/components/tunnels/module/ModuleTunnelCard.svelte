<!-- Карточка туннеля компонента: состояние, трафик и проверка связи. Одна запись на компонент: другой id — новый. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { ApiError } from '$lib/api/core';
	import { putModuleTunnelCheck } from '$lib/api/moduleTunnels';
	import { EmptyState, LoadError, LoadingSpinner, PageContainer, PageHeader, SaveError } from '$lib/components/layout';
	import { BackLink, Badge, LeaveGuard, SaveBar } from '$lib/components/ui';
	import { locale, m } from '$lib/i18n';
	import { moduleTitle, modules } from '$lib/stores/modules';
	import { moduleTunnels } from '$lib/stores/moduleTunnels';
	import { checkSchema } from '$lib/schemas/tunnel';
	import { Draft } from '$lib/utils/draft.svelte';
	import { notifications } from '$lib/stores/notifications';
	import { moduleTunnelStatus } from '$lib/utils/moduleTunnelState';
	import { badgeState } from '$lib/utils/tunnelState';
	import TunnelPageTitle from '../TunnelPageTitle.svelte';
	import CheckLog from '../edit/CheckLog.svelte';
	import TunnelCheckForm from '../edit/TunnelCheckForm.svelte';
	import TunnelTraffic from '../edit/TunnelTraffic.svelte';
	import { checkEdit, checkFields, touchedErrors, type CheckFormFields } from '../edit/checkFields';

	let { id }: { id: string } = $props();

	const t = $derived($moduleTunnels.data?.find((row) => row.id === id));
	let attempted = $state(false);
	/** Список перечитан: туннеля в нём можно больше не ждать. */
	let confirmed = $state(false);

	const draft = new Draft<CheckFormFields>(() => t && checkFields(t.check.settings));
	const errors = $derived(attempted && draft.form && draft.base ? touchedErrors(checkSchema, draft.form, draft.base) : {});
	const title = $derived(t ? moduleTitle($modules.data, t.module, locale.current) : '');
	const st = $derived(t ? moduleTunnelStatus(t, title) : null);
	const gone = $derived(draft.refused instanceof ApiError && draft.refused.code === 'not_found');

	onMount(() => void moduleTunnels.refetch().then(() => (confirmed = true)));

	function save(): void {
		const { form, base } = draft;
		if (!form || !base || draft.saving || !draft.dirty) return;
		attempted = true;
		if (Object.keys(touchedErrors(checkSchema, form, base)).length) return void notifications.error(m.tunnel_edit_fix_errors());
		const sent = { ...form };
		void draft.write(async () => {
			await putModuleTunnelCheck(id, checkEdit(sent, base));
			draft.accept(sent);
			attempted = false;
			notifications.success(m.tunnel_detail_saved());
			await moduleTunnels.refetch();
		});
	}

	function discard(): void {
		draft.discard();
		attempted = false;
	}
</script>

<TunnelPageTitle name={t?.name} />

<PageContainer width="narrow">
	<BackLink href="/tunnels" label={m.nav_item_tunnels()} />
	{#if t && st && draft.form && !gone}
		<PageHeader
			title={t.name}
			description={[t.kind, m.tunnels_module_component({ name: title }), t.interface].filter(Boolean).join(' · ')}
		/>
		{#if $moduleTunnels.error}
			<LoadError title={m.tunnel_detail_load_failed()} error={$moduleTunnels.error} onretry={() => moduleTunnels.refetch()} />
		{/if}
		<section class="kv-section" aria-label={m.tunnels_col_state()}>
			<div class="status">
				<Badge state={badgeState(st.tone)} size="md">{st.text}</Badge>
				{#if st.sub}<span class="note">{st.sub}</span>{/if}
			</div>
			<div class="kv-links">
				{#if st.action}<a class="kv-link" href={st.action.href}>{st.action.label}</a>{/if}
				{#if t.href && st.action?.href !== t.href}<a class="kv-link" href={t.href}>{m.tunnels_module_open()}</a>{/if}
			</div>
		</section>
		<TunnelTraffic id={t.id} />
		<TunnelCheckForm
			bind:form={() => draft.form!, (v) => (draft.form = v)}
			{errors}
			target={(draft.form.checkMethod === 'icmp') === (t.check.settings.method === 'icmp') ? t.check.target : ''}
		/>
		<CheckLog id={t.id} enabled={t.check.settings.enabled} />
		{#if !draft.dirty}<SaveError error={draft.refused} />{/if}
		<SaveBar dirty={draft.dirty} saving={draft.saving} onsave={save} oncancel={discard}>
			<SaveError error={draft.refused} />
		</SaveBar>
	{:else if gone || (confirmed && $moduleTunnels.data && !t)}
		<EmptyState title={m.tunnel_card_missing()} />
	{:else if $moduleTunnels.error}
		<LoadError title={m.tunnel_detail_load_failed()} error={$moduleTunnels.error} onretry={() => moduleTunnels.refetch()} />
	{:else}
		<LoadingSpinner />
	{/if}
</PageContainer>

<LeaveGuard dirty={draft.dirty} text={m.editor_discard_message()} cancelLabel={m.routing_page_stay()} ondiscard={discard} />

<style>
	.status {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 8px 12px;
		margin-bottom: 8px;
	}

	.note {
		font-size: 14px;
		color: var(--color-text-secondary);
		overflow-wrap: anywhere;
	}
</style>
