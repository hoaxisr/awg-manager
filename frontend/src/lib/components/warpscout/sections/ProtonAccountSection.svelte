<script lang="ts">
	import { api } from '$lib/api/client';
	import { m } from '$lib/i18n';
	import { SaveError } from '$lib/components/layout';
	import { Badge, ConfirmModal } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import { formatDate } from '$lib/utils/format';
	import type { FreeVpnState } from '../freeVpnState.svelte';
	import ProtonConnectForm from '../ProtonConnectForm.svelte';
	import WarpRouteField from '../WarpRouteField.svelte';
	import { protonCert, routeDisplayLabel } from '../warpscoutUi';

	interface Props {
		st: FreeVpnState;
		/** Идёт замена аккаунта: показана плашка подключения. Вкладка по нему прячет «Серверы». */
		replacing?: boolean;
	}

	let { st, replacing = $bindable(false) }: Props = $props();

	let confirm = $state<'delete' | 'rekey' | null>(null);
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

	const cert = $derived(protonCert(account));

	/** `done` — что сказать об успехе по ответу сервера. */
	async function run<T>(
		action: () => Promise<T>,
		failTitle: () => string,
		done: (value: T) => string,
		kind: 'key' | 'other' = 'key',
	): Promise<boolean> {
		const res = await st.runProton(action, failTitle, kind);
		confirm = null;
		if (res.ok) notifications.success(done(res.value));
		return res.ok || res.renewed;
	}

	/** Источник выбран или остаётся прежним: вставленные ключи больше не нужны. */
	function closeForm(): void {
		replacing = false;
		st.protonConfs = '';
	}

	// Запись новая и после отказа на полпути: подключаться ещё раз незачем.
	async function connect(failTitle: () => string, done: () => string): Promise<void> {
		if (await run(() => api.protonConnect(true), failTitle, done)) closeForm();
	}

	async function importConfs(confs: string[]): Promise<void> {
		if (await run(() => api.protonImport(confs), m.proton_fail_import, m.proton_imported)) closeForm();
	}

	function refresh(): void {
		const before = account?.publicKey;
		const hadTunnel = !!tunnel;
		void run(() => api.protonRefresh(), m.proton_fail_refresh, (next) =>
			next.publicKey === before ? m.proton_refreshed() : hadTunnel ? m.proton_refreshed_rekeyed() : m.proton_refreshed_new_key(),
		);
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
			<span class="kv-value">
				<span class="kv-mono" title={account.publicKey}>{account.publicKey.slice(0, 10)}…</span>
				{#if !st.targetsUnknown}
					<Badge state={tunnel ? 'ok' : 'off'}>
						{tunnel ? m.proton_key_used() : m.proton_key_free()}
					</Badge>
					{#if tunnel}<span>{tunnel.name}</span>{/if}
				{/if}
			</span>
		</div>
		{#if cert}
			{@const date = formatDate(cert.until.toISOString())}
			<div class="kv-row">
				<span class="kv-label">{m.freevpn_proton_row_cert()}</span>
				<span class="kv-value" class:expired={cert.expired}>
					{cert.expired ? m.proton_cert_expired({ date }) : m.proton_cert_until({ date })}
				</span>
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

	<div class="notices">
		{#if account?.oldKeys?.length}
			{#if ws?.protonMoveError}
				<SaveError error={ws.protonMoveError} title={m.proton_move_waiting()} />
			{:else}
				<p class="field-callout-warn pending" role="alert">{m.proton_move_pending()}</p>
			{/if}
		{/if}
		<!-- Что делать, говорит сама причина. -->
		{#if st.protonFailed}
			<SaveError error={st.protonFailed.error} title={st.protonFailed.title()} />
		{:else if account && ws?.protonError}
			<SaveError error={ws.protonError} title={m.proton_fail_renew()} />
		{:else if cert?.expired}
			<SaveError error={m.proton_expired_reason()} title={m.proton_expired()} note={m.proton_advice_rekey()} />
		{/if}
	</div>

	{#if account}
		<div class="kv-links">
			{#if account.source === 'free'}
				<button type="button" class="kv-link" disabled={st.protonBusy} onclick={refresh}>
					{m.freevpn_proton_refresh_link()}
				</button>
			{/if}
			<button
				type="button"
				class="kv-link"
				disabled={st.protonBusy}
				onclick={() => run(() => api.protonPing(), m.proton_fail_ping, m.proton_pinged, 'other')}
			>
				{m.freevpn_proton_ping_link()}
			</button>
			{#if account.source === 'free'}
				<button type="button" class="kv-link" disabled={st.protonBusy} onclick={() => (confirm = 'rekey')}>
					{m.proton_rekey()}
				</button>
			{/if}
			<button type="button" class="kv-link" disabled={st.protonBusy} onclick={() => (replacing ? closeForm() : (replacing = true))}>
				{replacing ? m.freevpn_proton_replace_cancel() : m.freevpn_proton_replace_link()}
			</button>
			<button
				type="button"
				class="kv-link kv-link-danger"
				disabled={st.protonBusy || st.targetsUnknown || !!tunnel}
				onclick={() => (confirm = 'delete')}
			>
				{m.proton_delete_key()}
			</button>
		</div>
		{#if tunnel}
			<p class="kv-muted">{m.proton_delete_blocked({ name: tunnel.name })}</p>
		{:else if st.targetsError}
			<p class="kv-muted">{m.proton_delete_unknown()}</p>
		{/if}
	{/if}

	{#if !account || replacing}
		{#if tunnel}<p class="kv-muted">{m.proton_replace_tunnel({ name: tunnel.name })}</p>{/if}
		<ProtonConnectForm
			busy={st.protonBusy}
			bind:raw={st.protonConfs}
			onconnect={() => connect(m.proton_fail_connect, m.proton_connected)}
			onimport={importConfs}
		/>
	{/if}
</section>

<ConfirmModal
	open={confirm === 'rekey'}
	title={m.proton_rekey_title()}
	message={m.proton_rekey_confirm()}
	secondary={tunnel ? m.proton_rekey_tunnel({ name: tunnel.name }) : undefined}
	confirmLabel={m.proton_rekey()}
	variant="primary"
	busy={st.protonBusy}
	onConfirm={() => connect(m.proton_fail_rekey, m.proton_rekeyed)}
	onClose={() => (confirm = null)}
/>

<ConfirmModal
	open={confirm === 'delete'}
	title={m.proton_delete_title()}
	message={m.proton_delete_confirm()}
	confirmLabel={m.common_delete()}
	variant="danger"
	busy={st.protonBusy}
	onConfirm={() => void run(() => api.protonDelete(), m.proton_fail_delete, m.proton_deleted, 'other')}
	onClose={() => (confirm = null)}
/>

<style>
	.notices {
		display: flex;
		flex-direction: column;
		gap: 8px;
		margin-top: 10px;
	}
	.notices:not(:has(*)) {
		display: none;
	}
	/* Размер — как у плашек отказа (SaveError). */
	.pending {
		font-size: 13px;
	}
	.expired {
		color: var(--color-error);
	}
</style>
