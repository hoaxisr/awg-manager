<script lang="ts">
	import { Play, Square, Trash2 } from 'lucide-svelte';
	import { api } from '$lib/api/client';
	import { m } from '$lib/i18n';
	import { Badge, Button, ConfirmModal, IconButton, PingButton } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import { tunnels as tunnelsStore, formatMasqueProbeTitle } from '$lib/stores/tunnels';
	import type { WarpMasqueTunnelStatus } from '$lib/types/warpscout';
	import { masqueSummary, warpErrorMessage } from './warpscoutUi';

	interface Props {
		tunnels: WarpMasqueTunnelStatus[];
		onchanged: () => void | Promise<void>;
	}

	let { tunnels, onchanged }: Props = $props();

	let busyId = $state('');
	let deleteTarget = $state<WarpMasqueTunnelStatus | null>(null);
	let deleting = $state(false);
	const masqueProbeMap = tunnelsStore.masqueProbeMap;

	async function toggleRun(t: WarpMasqueTunnelStatus): Promise<void> {
		if (busyId) return;
		busyId = t.id;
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
			notifications.error(warpErrorMessage(e));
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
			{@const isOn = t.enabled || t.running}
			{@const isConnecting = t.enabled && !t.running}
			<div class="mc-row">
				<div class="mc-info">
					<div class="mc-title-row">
						<span class="mc-name">{t.name}</span>
						<span class="mc-pill mono">{t.ndmsName || t.iface}</span>
						<Badge variant={t.running ? 'success' : isConnecting ? 'warning' : 'muted'} size="xs">
							{t.running ? m.warpscout_state_ok() : isConnecting ? m.tunnels_masque_connecting() : m.warpscout_badge_off()}
						</Badge>
						{#if t.warpPlus}
							<Badge variant="info" size="xs">WARP+</Badge>
						{/if}
						{#if t.running && probe?.state === 'connected' && probe.colo}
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
					{#if t.lastError}
						<div class="mc-err">{t.lastError}</div>
					{/if}
				</div>
				<div class="mc-actions">
					{#if t.running}
						<PingButton
							size="sm"
							connectivity={probe ? probe.state : 'idle'}
							latencyMs={probe?.latencyMs ?? null}
							checking={probe?.state === 'checking'}
							title={formatMasqueProbeTitle(probe)}
							onclick={() => void tunnelsStore.probeMasque(t.id)}
						/>
					{/if}
					<Button
						size="sm"
						variant={isOn ? 'secondary' : 'outline-primary'}
						loading={busyId === t.id}
						disabled={busyId !== '' && busyId !== t.id}
						onclick={() => void toggleRun(t)}
					>
						{#snippet iconBefore()}
							{#if isOn}<Square size={12} />{:else}<Play size={12} />{/if}
						{/snippet}
						{isOn ? m.common_stop() : m.common_start()}
					</Button>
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
		gap: 0.2rem;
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
	.mc-err {
		font-size: 0.72rem;
		color: var(--color-error);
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
