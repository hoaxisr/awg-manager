<script lang="ts">
	import { m } from '$lib/i18n';
	import { api } from '$lib/api/client';
	import { Button, Card, ConfirmModal } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import { formatDate } from '$lib/utils/format';
	import type { ProtonAccount, WarpApplyRequest, WarpTunnelRef } from '$lib/types/warpscout';
	import ProtonConnectForm from './ProtonConnectForm.svelte';
	import ProtonServerList from './ProtonServerList.svelte';
	import { parseGoTime, warpErrorMessage } from './warpscoutUi';

	interface Props {
		account: ProtonAccount | null;
		unreadable: boolean;
		/** Почему не продлился ключ; '' — всё в порядке. */
		renewError?: string;
		/** Почему туннель ещё не переведён на новый ключ. */
		moveError?: string;
		targets: WarpTunnelRef[];
		/** Маршрут запросов — маршрут сканера (подпись для пользователя). */
		routeSummary: string;
		onchanged: () => Promise<void>;
		ontargetschanged: () => Promise<void>;
	}

	let { account, unreadable, renewError = '', moveError = '', targets, routeSummary, onchanged, ontargetschanged }: Props = $props();

	let busy = $state(false);
	let replacing = $state(false);
	let confirmDelete = $state(false);
	let confirmRekey = $state(false);

	const tunnel = $derived(targets.find((t) => t.isProton) ?? null);
	const certExpires = $derived(account?.source === 'free' ? parseGoTime(account.certExpires) : null);
	const expired = $derived(!!certExpires && certExpires.getTime() <= Date.now());

	async function run(fn: () => Promise<unknown>, ok: string | (() => string), reloadTargets = false): Promise<void> {
		busy = true;
		try {
			await fn();
			notifications.success(typeof ok === 'string' ? ok : ok());
			replacing = false;
			await (reloadTargets ? Promise.all([onchanged(), ontargetschanged()]) : onchanged());
		} catch (e) {
			notifications.error(warpErrorMessage(e));
			// Отказ мог случиться на полпути (ключ уже новый, туннель — нет).
			await Promise.all([onchanged(), ontargetschanged()]);
		} finally {
			busy = false;
		}
	}

	function apply(req: WarpApplyRequest): void {
		void run(
			async () => {
				const { tunnel: created } = await api.warpscoutApply(req);
				if (created?.startError) {
					notifications.warning(m.warpscout_created_not_started({ name: created.name, reason: created.startError }));
				}
			},
			req.action === 'create' ? m.proton_created() : m.proton_switched(),
			true,
		);
	}

	/** Обновление может кончиться новым ключом: прежний Proton уже не продлевает. */
	function refresh(): void {
		const before = account?.publicKey;
		const hadTunnel = !!tunnel;
		let after: string | undefined;
		void run(
			async () => {
				after = (await api.protonRefresh()).publicKey;
			},
			() => {
				if (after === before) return m.proton_refreshed();
				return hadTunnel ? m.proton_refreshed_rekeyed() : m.proton_refreshed_new_key();
			},
			true,
		);
	}

	async function rekey(): Promise<void> {
		await run(() => api.protonConnect(true), m.proton_rekeyed(), true);
		confirmRekey = false;
	}

	async function remove(): Promise<void> {
		await run(() => api.protonDelete(), m.proton_deleted());
		confirmDelete = false;
	}
</script>

<Card padding="sm">
	{#snippet header()}
		<div class="head">
			<h3>ProtonVPN</h3>
			{#if account}
				<div class="actions">
					{#if account.source === 'free'}
						<Button size="sm" disabled={busy} onclick={refresh}>
							{m.proton_refresh()}
						</Button>
						<Button size="sm" disabled={busy} onclick={() => (confirmRekey = true)}>
							{m.proton_rekey()}
						</Button>
					{/if}
					<Button size="sm" disabled={busy} onclick={() => run(() => api.protonPing(), m.proton_pinged())}>
						{m.proton_ping()}
					</Button>
					<Button size="sm" variant="ghost" disabled={busy} onclick={() => (replacing = !replacing)}>
						{m.proton_replace()}
					</Button>
					<Button size="sm" variant="ghost" disabled={busy || !!tunnel} onclick={() => (confirmDelete = true)}>
						{m.common_delete()}
					</Button>
				</div>
			{/if}
		</div>
	{/snippet}

	<div class="body">
		{#if unreadable}
			<div class="field-hint">{m.proton_unreadable()}</div>
		{/if}
		<div class="field-hint">{m.proton_route_note({ route: routeSummary })}</div>
		{#if account}
			<div class="info">
				<span>{account.source === 'free' ? m.proton_source_free() : m.proton_source_custom()}</span>
				<span class="mono" title={account.publicKey}>{account.publicKey.slice(0, 10)}…</span>
				{#if account.certExpires && certExpires}
					<span class:expired>
						{expired
							? m.proton_cert_expired({ date: formatDate(account.certExpires) })
							: m.proton_cert_until({ date: formatDate(account.certExpires) })}
					</span>
				{/if}
				<span>{m.proton_servers_count({ count: account.servers?.length ?? 0 })}</span>
			</div>
			{#if renewError}
				<div class="renew-error" role="alert">{m.proton_renew_failed({ reason: renewError })}</div>
			{:else if expired}
				<div class="renew-error" role="alert">{m.proton_expired_hint()}</div>
			{/if}
			{#if account.oldKeys?.length}
				<div class="renew-error" role="alert">{moveError || m.proton_move_pending()}</div>
			{/if}
			{#if tunnel}
				<div class="field-hint">{m.proton_delete_blocked({ name: tunnel.name })}</div>
			{/if}
		{/if}
		{#if replacing && tunnel}
			<div class="field-hint">{m.proton_replace_tunnel({ name: tunnel.name })}</div>
		{/if}
		{#if !account || replacing}
			<ProtonConnectForm
				{busy}
				onconnect={() => run(() => api.protonConnect(true), m.proton_connected(), true)}
				onimport={(confs) => run(() => api.protonImport(confs), m.proton_imported(), true)}
			/>
		{/if}
		{#if account && !replacing}
			<ProtonServerList servers={account.servers ?? []} {tunnel} {targets} {busy} {expired} onapply={apply} />
		{/if}
	</div>
</Card>

<ConfirmModal
	open={confirmRekey}
	title={m.proton_rekey_title()}
	message={m.proton_rekey_confirm()}
	secondary={tunnel ? m.proton_rekey_tunnel({ name: tunnel.name }) : undefined}
	confirmLabel={m.proton_rekey()}
	variant="primary"
	{busy}
	onConfirm={rekey}
	onClose={() => (confirmRekey = false)}
/>

<ConfirmModal
	open={confirmDelete}
	title={m.proton_delete_title()}
	message={m.proton_delete_confirm()}
	confirmLabel={m.common_delete()}
	variant="danger"
	{busy}
	onConfirm={remove}
	onClose={() => (confirmDelete = false)}
/>

<style>
	.head {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 0.5rem;
		flex-wrap: wrap;
	}
	h3 {
		margin: 0;
		font-size: 0.95rem;
	}
	.actions {
		display: flex;
		gap: 0.35rem;
		flex-wrap: wrap;
	}
	.body {
		display: flex;
		flex-direction: column;
		gap: 0.6rem;
	}
	.info {
		display: flex;
		flex-wrap: wrap;
		gap: 0.4rem 1rem;
		font-size: 0.8rem;
	}
	.mono {
		font-family: var(--font-mono);
	}
	.expired,
	.renew-error {
		color: var(--color-error);
	}
	.renew-error {
		font-size: 0.8rem;
		overflow-wrap: anywhere;
	}
</style>
