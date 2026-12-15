<script lang="ts">
	import { Play, Square, Trash2 } from 'lucide-svelte';
	import { api } from '$lib/api/client';
	import { m } from '$lib/i18n';
	import { Badge, Button, ConfirmModal, IconButton, PingButton, Toggle } from '$lib/components/ui';
	import TunnelReferencedModal from '$lib/components/tunnels/TunnelReferencedModal.svelte';
	import { notifications } from '$lib/stores/notifications';
	import { tunnels as tunnelsStore, formatMasqueProbeTitle } from '$lib/stores/tunnels';
	import type { TunnelReferencedError } from '$lib/types';
	import type { WarpMasqueTunnelStatus } from '$lib/types/warpscout';
	import { masqueSummary, warpErrorMessage } from './warpscoutUi';

	interface Props {
		tunnels: WarpMasqueTunnelStatus[];
		onchanged: () => void | Promise<void>;
	}

	let { tunnels, onchanged }: Props = $props();

	let busyId = $state('');
	let busyAction = $state<'run' | 'route' | ''>('');
	let deleteTarget = $state<WarpMasqueTunnelStatus | null>(null);
	let deleting = $state(false);
	let referencedDetails = $state<TunnelReferencedError | null>(null);
	let referencedTunnelName = $state('');
	const masqueProbeMap = tunnelsStore.masqueProbeMap;

	async function toggleRun(t: WarpMasqueTunnelStatus): Promise<void> {
		if (busyId || t.unreadable) return;
		busyId = t.id;
		busyAction = 'run';
		const isOn = t.enabled || t.running;
		try {
			if (isOn) {
				await api.warpscoutMasqueStop(t.id);
				tunnelsStore.clearMasqueProbe(t.id);
				notifications.success(m.warpscout_masque_tunnel_stopped({ name: t.name }));
			} else {
				await api.warpscoutMasqueStart(t.id);
				tunnelsStore.clearMasqueProbe(t.id);
				notifications.success(m.warpscout_masque_tunnel_started({ name: t.name }));
			}
			await onchanged();
		} catch (e) {
			notifications.error(warpErrorMessage(e));
		} finally {
			busyId = '';
			busyAction = '';
		}
	}

	async function toggleDefaultRoute(t: WarpMasqueTunnelStatus, next: boolean): Promise<void> {
		if (busyId || t.unreadable) return;
		busyId = t.id;
		busyAction = 'route';
		try {
			await api.warpscoutMasqueDefaultRoute(t.id, next);
			notifications.success(
				next
					? m.warpscout_masque_default_route_on({ name: t.name })
					: m.warpscout_masque_default_route_off({ name: t.name }),
			);
			await onchanged();
		} catch (e) {
			notifications.error(warpErrorMessage(e));
		} finally {
			busyId = '';
			busyAction = '';
		}
	}

	async function confirmDelete(): Promise<void> {
		const t = deleteTarget;
		if (!t || deleting) return;
		deleting = true;
		try {
			await api.warpscoutMasqueDelete(t.id);
			tunnelsStore.clearMasqueProbe(t.id);
			notifications.success(m.warpscout_masque_tunnel_deleted({ name: t.name }));
			deleteTarget = null;
			await onchanged();
		} catch (e) {
			if (e instanceof Error && e.message === 'tunnel_referenced') {
				const refErr = e as Error & { details: TunnelReferencedError };
				deleteTarget = null;
				referencedDetails = refErr.details;
				referencedTunnelName = t.name;
			} else {
				notifications.error(warpErrorMessage(e));
			}
		} finally {
			deleting = false;
		}
	}
</script>

<section class="masque-card">
	<div class="mc-head">
		<h3>{m.warpscout_masque_tunnels_title()}</h3>
		<Badge variant="muted" size="xs">{tunnels.length}</Badge>
	</div>
	<div class="mc-list">
		{#each tunnels as t (t.id)}
			{@const probe = $masqueProbeMap.get(t.id)}
			{@const isUnreadable = Boolean(t.unreadable)}
			{@const isOn = !isUnreadable && (t.enabled || t.running)}
			{@const isConnecting = !isUnreadable && t.enabled && !t.running}
			{@const hasDefaultRoute = t.defaultRoute !== false}
			<div class="mc-row">
				<div class="mc-info">
					<div class="mc-title-row">
						<span class="mc-name">{t.name}</span>
						<span class="mc-pill mono">{t.ndmsName || t.iface}</span>
						{#if isUnreadable}
							<Badge variant="warning" size="xs">{m.warpscout_masque_unreadable_badge()}</Badge>
						{:else}
							<Badge variant={t.running ? 'success' : isConnecting ? 'warning' : 'muted'} size="xs">
								{t.running ? m.warpscout_state_ok() : isConnecting ? m.tunnels_masque_connecting() : m.warpscout_badge_off()}
							</Badge>
						{/if}
						{#if t.warpPlus}
							<Badge variant="info" size="xs">WARP+</Badge>
						{/if}
						{#if !isUnreadable && t.running && probe?.state === 'connected' && probe.colo}
							<Badge variant="muted" size="xs" mono>{probe.colo}{probe.loc ? ` · ${probe.loc}` : ''}</Badge>
						{/if}
					</div>
					<div class="mc-meta mono">
						<span>{masqueSummary(t.masque)}</span>
						<span>·</span>
						<span>{t.endpoint}</span>
						<span>·</span>
						<span>{t.addressV4}</span>
					</div>
					{#if isUnreadable}
						<div class="mc-warn">{m.warpscout_masque_unreadable_hint()}</div>
					{:else if t.lastError}
						<div class="mc-err">{t.lastError}</div>
					{/if}
					{#if !isUnreadable}
						<div class="mc-policy-row">
							<Toggle
								checked={hasDefaultRoute}
								controlled
								size="sm"
								label={m.warpscout_masque_default_route_label()}
								loading={busyId === t.id && busyAction === 'route'}
								disabled={busyId !== ''}
								onchange={(next) => void toggleDefaultRoute(t, next)}
							/>
						</div>
					{/if}
				</div>
				<div class="mc-actions">
					{#if !isUnreadable && t.running}
						<PingButton
							size="sm"
							connectivity={probe ? probe.state : 'idle'}
							latencyMs={probe?.latencyMs ?? null}
							checking={probe?.state === 'checking'}
							title={formatMasqueProbeTitle(probe)}
							onclick={() => void tunnelsStore.probeMasque(t.id)}
						/>
					{/if}
					{#if !isUnreadable}
						<Button
							size="sm"
							variant={isOn ? 'secondary' : 'outline-primary'}
							loading={busyId === t.id && busyAction === 'run'}
							disabled={busyId !== '' && !(busyId === t.id && busyAction === 'run')}
							onclick={() => void toggleRun(t)}
						>
							{#snippet iconBefore()}
								{#if isOn}<Square size={12} />{:else}<Play size={12} />{/if}
							{/snippet}
							{isOn ? m.common_stop() : m.common_start()}
						</Button>
					{/if}
					<IconButton
						variant="danger"
						ariaLabel={m.common_delete()}
						title={m.common_delete()}
						disabled={busyId === t.id}
						onclick={() => (deleteTarget = t)}
					>
						<Trash2 size={14} />
					</IconButton>
				</div>
			</div>
		{/each}
	</div>
</section>

<ConfirmModal
	open={deleteTarget !== null}
	title={m.warpscout_masque_del_title()}
	message={deleteTarget
		? m.warpscout_masque_del_msg({
				name: deleteTarget.name,
				iface: deleteTarget.ndmsName || deleteTarget.iface,
			})
		: ''}
	confirmLabel={m.common_delete()}
	variant="danger"
	busy={deleting}
	onConfirm={confirmDelete}
	onClose={() => (deleteTarget = null)}
/>

<TunnelReferencedModal
	open={referencedDetails !== null}
	details={referencedDetails}
	tunnelName={referencedTunnelName}
	onclose={() => {
		referencedDetails = null;
		referencedTunnelName = '';
	}}
/>

<style>
	.masque-card {
		margin-top: 0.75rem;
		border: 1px solid var(--color-border);
		border-radius: var(--radius);
		background: var(--color-bg-secondary);
		overflow: hidden;
	}
	.mc-head {
		display: flex;
		align-items: center;
		gap: 0.45rem;
		padding: 0.55rem 0.85rem;
		border-bottom: 1px solid var(--color-border);
	}
	.mc-head h3 {
		margin: 0;
		font-size: 0.86rem;
		font-weight: 600;
		color: var(--color-text-primary);
	}
	.mc-list {
		display: flex;
		flex-direction: column;
	}
	.mc-row {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 0.65rem;
		padding: 0.6rem 0.85rem;
		border-bottom: 1px solid var(--color-border);
		flex-wrap: wrap;
	}
	.mc-row:last-child {
		border-bottom: 0;
	}
	.mc-info {
		display: flex;
		flex-direction: column;
		gap: 0.25rem;
		min-width: 0;
		flex: 1 1 16rem;
	}
	.mc-title-row {
		display: flex;
		align-items: center;
		gap: 0.4rem;
		flex-wrap: wrap;
	}
	.mc-name {
		font-weight: 600;
		font-size: 0.82rem;
		color: var(--color-text-primary);
	}
	.mc-pill {
		font-size: 0.7rem;
		padding: 0.05rem 0.36rem;
		border-radius: 4px;
		border: 1px solid var(--color-border);
		background: var(--color-bg-tertiary);
		color: var(--color-text-secondary);
	}
	.mc-meta {
		display: flex;
		align-items: center;
		gap: 0.35rem;
		flex-wrap: wrap;
		font-size: 0.71rem;
		color: var(--color-text-muted);
	}
	.mc-policy-row {
		margin-top: 0.15rem;
	}
	.mc-err {
		font-size: 0.72rem;
		color: var(--color-error);
		word-break: break-word;
	}
	.mc-warn {
		font-size: 0.72rem;
		color: var(--color-warning);
		word-break: break-word;
	}
	.mc-actions {
		display: inline-flex;
		align-items: center;
		gap: 0.35rem;
		flex-shrink: 0;
	}
	.mono {
		font-family: var(--font-mono);
	}
</style>
