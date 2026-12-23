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
	import { parseGoTime, routeDisplayLabel, warpCause } from '../warpscoutUi';

	interface Props {
		st: FreeVpnState;
		/** Идёт замена аккаунта: показана плашка подключения. Вкладка по нему прячет «Серверы». */
		replacing?: boolean;
	}

	let { st, replacing = $bindable(false) }: Props = $props();

	let confirm = $state<'delete' | 'rekey' | null>(null);
	let editingRoute = $state(false);
	/** Последнее действие не удалось; следующее действие убирает сообщение. */
	let failed = $state<{ title: string; error: unknown; advice?: 'rekey' | 'recreate' } | null>(null);
	/** Ключ просили сменить, а сервер оставил прежний. */
	let keptKey = $state(false);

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

	const expires = $derived(account?.source === 'free' ? parseGoTime(account.certExpires) : null);
	const expired = $derived(!!expires && expires.getTime() < Date.now());
	// Что делать, если новый ключ не выдан: занятый туннелем ключ удалить нельзя.
	const recreateAdvice = $derived(
		!account
			? m.proton_advice_connect()
			: account.source !== 'free'
				? undefined
				: tunnel
					? m.proton_advice_tunnel({ name: tunnel.name })
					: m.proton_advice_free(),
	);

	const reloadAll = () => Promise.all([st.reload(), st.reloadTargets()]);

	/** `done` выполняется после перечитывания: ему видны новый ключ и новые серверы. */
	async function run(action: () => Promise<unknown>, failTitle: string, done: () => void, advice?: 'rekey' | 'recreate'): Promise<void> {
		st.protonBusy = true;
		failed = null;
		keptKey = false;
		try {
			await action();
			replacing = false;
			await reloadAll();
			done();
		} catch (e) {
			failed = { title: failTitle, error: warpCause(e), advice };
			// Отказ мог случиться на полпути: ключ уже новый, а туннель ещё на прежнем.
			await reloadAll();
		} finally {
			st.protonBusy = false;
			confirm = null;
		}
	}

	function rekey(): void {
		const before = account?.publicKey;
		void run(() => api.protonConnect(true), m.proton_fail_rekey(), () => {
			if (st.ws?.proton?.publicKey === before) keptKey = true;
			else notifications.success(m.proton_rekeyed());
		}, 'recreate');
	}

	function refresh(): void {
		const before = account?.publicKey;
		const hadTunnel = !!tunnel;
		void run(() => api.protonRefresh(), m.proton_fail_refresh(), () => {
			const same = st.ws?.proton?.publicKey === before;
			notifications.success(
				same ? m.proton_refreshed() : hadTunnel ? m.proton_refreshed_rekeyed() : m.proton_refreshed_new_key(),
			);
		}, 'rekey');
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
		{#if expires}
			<div class="kv-row">
				<span class="kv-label">{m.freevpn_proton_row_cert()}</span>
				{#if expired}
					<span class="kv-value expired">{m.proton_cert_expired({ date: formatDate(expires.toISOString()) })}</span>
				{:else}
					<span class="kv-value">{formatDate(expires.toISOString())}</span>
				{/if}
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
			<p class="field-callout-warn" role="alert">{ws?.protonMoveError || m.proton_move_pending()}</p>
		{/if}
		{#if failed}
			<SaveError error={failed.error} title={failed.title} note={failed.advice === 'rekey' ? m.proton_advice_rekey() : failed.advice ? recreateAdvice : undefined} />
		{:else if keptKey}
			<SaveError error={m.proton_key_kept_reason()} title={m.proton_key_kept()} note={recreateAdvice} />
		{:else if account && ws?.protonError}
			<SaveError error={ws.protonError} title={m.proton_fail_renew()} note={m.proton_advice_rekey()} />
		{:else if expired}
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
				onclick={() => run(() => api.protonPing(), m.proton_fail_ping(), () => notifications.success(m.proton_pinged()))}
			>
				{m.freevpn_proton_ping_link()}
			</button>
			{#if account.source === 'free'}
				<button type="button" class="kv-link" disabled={st.protonBusy} onclick={() => (confirm = 'rekey')}>
					{m.proton_rekey()}
				</button>
			{/if}
			<button type="button" class="kv-link" disabled={st.protonBusy} onclick={() => (replacing = !replacing)}>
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
		<ProtonConnectForm
			busy={st.protonBusy}
			onconnect={() => run(() => api.protonConnect(true), m.proton_fail_connect(), () => notifications.success(m.proton_connected()), 'recreate')}
			onimport={(confs) => run(() => api.protonImport(confs), m.proton_fail_import(), () => notifications.success(m.proton_imported()))}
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
	onConfirm={rekey}
	onClose={() => (confirm = null)}
/>

<ConfirmModal
	open={confirm === 'delete'}
	title={m.proton_delete_title()}
	message={m.proton_delete_confirm()}
	confirmLabel={m.common_delete()}
	variant="danger"
	busy={st.protonBusy}
	onConfirm={() => run(() => api.protonDelete(), m.proton_fail_delete(), () => notifications.success(m.proton_deleted()))}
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
	.expired {
		color: var(--color-error);
	}
</style>
