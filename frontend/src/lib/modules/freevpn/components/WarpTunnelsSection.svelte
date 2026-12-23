<script lang="ts">
	import { m } from '$lib/i18n';
	import { Badge, Button, Card, Toggle } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import type { TunnelTarget } from '../api';
	import type { FreeVpnWarpState } from '../state.svelte';
	import { modeLabel, targetSelectable } from '../warpForms';
	import WarpCreateEditor from './WarpCreateEditor.svelte';
	import WarpExportEditor from './WarpExportEditor.svelte';
	import WarpSwapEditor from './WarpSwapEditor.svelte';

	interface Props {
		st: FreeVpnWarpState;
	}

	let { st }: Props = $props();

	let createOpen = $state(false);
	let exportOpen = $state(false);
	let swapTunnel = $state<TunnelTarget | null>(null);
	let swapOpen = $state(false);

	const hasAccount = $derived(st.data?.account !== null && st.data?.account !== undefined);
	const autoRename = $derived(st.data?.config.autoRename !== false);
	const warpTunnels = $derived(st.targets.filter((t) => t.isWarp));
	const canSwapAny = $derived(st.targets.some(targetSelectable));

	function openSwap(t: TunnelTarget | null): void {
		swapTunnel = t;
		swapOpen = true;
	}

	async function toggleAutoRename(checked: boolean): Promise<void> {
		if (await st.saveConfig({ autoRename: checked })) {
			notifications.success(m.m_freevpn_autorename_saved());
		}
	}
</script>

<Card>
	<section class="kv-section">
		<div class="tunnels-head">
			<div>
				<h2 class="kv-title">{m.m_freevpn_tunnels_title()}</h2>
				<p class="kv-desc">{m.m_freevpn_tunnels_desc()}</p>
			</div>
			{#if warpTunnels.length > 0}
				<a class="kv-link" href="/tunnels">{m.freevpn_step_open_tunnels()}</a>
			{/if}
		</div>

		{#if st.targetsPending && warpTunnels.length === 0}
			<p class="kv-muted">{m.common_loading()}</p>
		{:else if warpTunnels.length === 0}
			<p class="kv-muted">{m.m_freevpn_tunnels_empty()}</p>
		{:else}
			<ul class="tunnel-list">
				{#each warpTunnels as t (`${t.mode}:${t.id}`)}
					<li class="tunnel-item">
						<div class="tunnel-main">
							<div class="tunnel-title-row">
								<span class="tunnel-name">{t.name || t.id}</span>
								<Badge state={t.running ? 'ok' : 'off'}>
									{t.running ? m.m_freevpn_tunnel_status_running() : m.m_freevpn_tunnel_status_stopped()}
								</Badge>
								<Badge variant="muted" size="xs">{modeLabel(t.mode)}</Badge>
							</div>
							<div class="tunnel-meta kv-muted">
								<span class="kv-mono">{t.endpoint || m.warpscout_target_no_endpoint()}</span>
								{#if t.addressV4}
									<span>·</span>
									<span class="kv-mono">{t.addressV4}</span>
								{/if}
								{#if t.iface}
									<span>·</span>
									<span>{t.iface}</span>
								{/if}
							</div>
						</div>
						<div class="tunnel-actions">
							{#if targetSelectable(t)}
								<Button size="sm" variant="secondary" onclick={() => openSwap(t)}>
									{m.warpscout_swap_btn()}
								</Button>
							{:else if t.protected}
								<span class="kv-muted">{t.protectReason || m.warpscout_target_protected_short()}</span>
							{/if}
						</div>
					</li>
				{/each}
			</ul>
		{/if}

		<div class="kv-actions">
			<Button variant="primary" disabled={!hasAccount} onclick={() => (createOpen = true)}>
				{m.m_freevpn_create_tunnel_btn()}
			</Button>
			{#if canSwapAny}
				<Button variant="secondary" onclick={() => openSwap(null)}>
					{m.warpscout_modal_swap_title()}
				</Button>
			{/if}
			<Button variant="ghost" disabled={!hasAccount} onclick={() => (exportOpen = true)}>
				{m.m_freevpn_export_conf_btn()}
			</Button>
		</div>

		<div class="rename-row">
			<Toggle
				checked={autoRename}
				size="sm"
				spinner="none"
				controlled
				disabled={st.saving}
				label={m.m_freevpn_autorename_label()}
				onchange={toggleAutoRename}
			/>
		</div>
	</section>
</Card>

{#if createOpen}
	<WarpCreateEditor {st} ondone={() => st.reloadAll()} onclose={() => (createOpen = false)} />
{/if}

{#if swapOpen}
	<WarpSwapEditor
		{st}
		initialTunnel={swapTunnel}
		ondone={() => st.reloadAll()}
		onclose={() => {
			swapOpen = false;
			swapTunnel = null;
		}}
	/>
{/if}

{#if exportOpen}
	<WarpExportEditor onclose={() => (exportOpen = false)} />
{/if}

<style>
	.tunnels-head {
		display: flex;
		align-items: flex-start;
		justify-content: space-between;
		gap: 0.75rem;
	}
	.tunnel-list {
		list-style: none;
		margin: 0;
		padding: 0;
		display: flex;
		flex-direction: column;
		gap: 0.5rem;
	}
	.tunnel-item {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 0.75rem;
		padding: 0.65rem 0.75rem;
		border: 1px solid var(--color-border);
		border-radius: var(--radius-sm);
		background: var(--color-bg-tertiary);
	}
	.tunnel-main {
		display: flex;
		flex-direction: column;
		gap: 0.25rem;
		min-width: 0;
	}
	.tunnel-title-row {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: 0.4rem;
	}
	.tunnel-name {
		font-weight: 600;
		color: var(--color-text-primary);
		overflow-wrap: anywhere;
	}
	.tunnel-meta {
		display: flex;
		flex-wrap: wrap;
		gap: 0.35rem;
		font-size: 0.8rem;
		overflow-wrap: anywhere;
	}
	.tunnel-actions {
		flex-shrink: 0;
	}
	.rename-row {
		padding-top: 0.25rem;
	}
	@media (max-width: 640px) {
		.tunnel-item {
			flex-direction: column;
			align-items: flex-start;
		}
		.tunnel-actions {
			width: 100%;
		}
	}
</style>
