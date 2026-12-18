<script lang="ts">
	import { api } from '$lib/api/client';
	import { m } from '$lib/i18n';
	import { ConfirmModal } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import { formatDate } from '$lib/utils/format';
	import type { FreeVpnState } from '../freeVpnState.svelte';
	import ProtonConnectForm from '../ProtonConnectForm.svelte';
	import WarpRouteField from '../WarpRouteField.svelte';
	import { routeDisplayLabel, warpErrorMessage } from '../warpscoutUi';

	interface Props {
		st: FreeVpnState;
		/** Идёт замена аккаунта: показана плашка подключения. Вкладка по нему прячет «Серверы». */
		replacing?: boolean;
	}

	let { st, replacing = $bindable(false) }: Props = $props();

	let confirmDelete = $state(false);
	let editingRoute = $state(false);

	const ws = $derived(st.ws);
	const account = $derived(ws?.proton ?? null);
	const tunnel = $derived(st.targets.find((t) => t.isProton) ?? null);
	const routeLabel = $derived(
		routeDisplayLabel(ws?.routes ?? [], ws?.defaultWan ?? '', (ws?.config.scanInterface ?? '').trim()),
	);
	// Аккаунта не стало (удалён в другой вкладке): заменять нечего.
	$effect(() => {
		if (!account) replacing = false;
	});

	async function run(action: () => Promise<unknown>, okMessage: string): Promise<void> {
		st.protonBusy = true;
		try {
			await action();
			notifications.success(okMessage);
			replacing = false;
			await st.reload();
		} catch (e) {
			notifications.error(warpErrorMessage(e));
		} finally {
			st.protonBusy = false;
			confirmDelete = false;
		}
	}
</script>

<section class="kv-section">
	<h2 class="kv-title">{m.freevpn_proton_title()}</h2>
	<p class="kv-desc">{m.freevpn_proton_desc()}</p>

	{#if ws?.protonUnreadable}
		<p class="field-callout-warn">{m.proton_unreadable()}</p>
	{/if}

	{#if account}
		<div class="kv-row">
			<span class="kv-label">{m.freevpn_proton_row_source()}</span>
			<span class="kv-value">{account.source === 'free' ? m.proton_source_free() : m.proton_source_custom()}</span>
		</div>
		<div class="kv-row">
			<span class="kv-label">{m.freevpn_proton_row_key()}</span>
			<span class="kv-value kv-mono" title={account.publicKey}>{account.publicKey.slice(0, 10)}…</span>
		</div>
		{#if account.source === 'free' && account.certExpires}
			<div class="kv-row">
				<span class="kv-label">{m.freevpn_proton_row_cert()}</span>
				<span class="kv-value">{formatDate(account.certExpires)}</span>
			</div>
		{/if}
		<div class="kv-row">
			<span class="kv-label">{m.freevpn_proton_row_servers()}</span>
			<span class="kv-value">{account.servers?.length ?? 0}</span>
		</div>
	{/if}

	<div class="kv-row">
		<span class="kv-label">{m.freevpn_proton_row_route()}</span>
		<span class="kv-value">
			{routeLabel}
			<button type="button" class="kv-link" aria-expanded={editingRoute} onclick={() => (editingRoute = !editingRoute)}>
				{m.freevpn_proton_route_change()}
			</button>
		</span>
	</div>
	{#if editingRoute}
		<WarpRouteField {st} />
	{/if}
	<p class="kv-muted">{m.proton_route_note({ route: routeLabel })}</p>

	{#if account}
		<div class="kv-links">
			{#if account.source === 'free'}
				<button
					type="button"
					class="kv-link"
					disabled={st.protonBusy}
					onclick={() => run(() => api.protonRefresh(), m.proton_refreshed())}
				>
					{m.freevpn_proton_refresh_link()}
				</button>
			{/if}
			<button type="button" class="kv-link" disabled={st.protonBusy} onclick={() => run(() => api.protonPing(), m.proton_pinged())}>
				{m.freevpn_proton_ping_link()}
			</button>
			<button type="button" class="kv-link" disabled={st.protonBusy} onclick={() => (replacing = !replacing)}>
				{replacing ? m.freevpn_proton_replace_cancel() : m.freevpn_proton_replace_link()}
			</button>
			<button
				type="button"
				class="kv-link kv-link-danger"
				disabled={st.protonBusy || !!tunnel}
				onclick={() => (confirmDelete = true)}
			>
				{m.common_delete()}
			</button>
		</div>
	{/if}

	{#if !account || replacing}
		<ProtonConnectForm
			busy={st.protonBusy}
			onconnect={() => run(() => api.protonConnect(true), m.proton_connected())}
			onimport={(confs) => run(() => api.protonImport(confs), m.proton_imported())}
		/>
	{/if}
</section>

<ConfirmModal
	open={confirmDelete}
	title={m.proton_delete_title()}
	message={m.proton_delete_confirm()}
	confirmLabel={m.common_delete()}
	variant="danger"
	busy={st.protonBusy}
	onConfirm={() => run(() => api.protonDelete(), m.proton_deleted())}
	onClose={() => (confirmDelete = false)}
/>
