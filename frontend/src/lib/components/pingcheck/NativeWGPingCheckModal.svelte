<script lang="ts">
	import { m } from '$lib/i18n';
	import { notifyFailure } from '$lib/utils/failure';
	import { api } from '$lib/api/client';
	import { notifications } from '$lib/stores/notifications';
	import { SideDrawer, FormToggle, Button, Dropdown } from '$lib/components/ui';
	import type { NativePingCheckConfig, NativePingCheckStatus } from '$lib/types';

	interface Props {
		open: boolean;
		tunnelId: string;
		tunnelName: string;
		status: NativePingCheckStatus | null;
		onclose: () => void;
		onSaved: () => void;
		onRemoved: () => void;
	}

	let { open = $bindable(false), tunnelId, tunnelName, status, onclose, onSaved, onRemoved }: Props = $props();

	let saving = $state(false);
	let removing = $state(false);

	// Form fields
	let host = $state('8.8.8.8');
	let mode = $state<'icmp' | 'connect' | 'tls'>('icmp');
	let updateInterval = $state(10);
	let maxFails = $state(3);
	let minSuccess = $state(1);
	let timeout = $state(5);
	let port = $state(443);
	let restart = $state(true);

	let needsPort = $derived(mode === 'connect' || mode === 'tls');

	const presets = [
		{ label: 'ICMP 8.8.8.8', host: '8.8.8.8', mode: 'icmp' as const },
		{ label: 'ICMP 1.1.1.1', host: '1.1.1.1', mode: 'icmp' as const },
		{ label: 'TCP 8.8.8.8:53', host: '8.8.8.8', mode: 'connect' as const, port: 53 },
		{ label: 'TLS 1.1.1.1:443', host: '1.1.1.1', mode: 'tls' as const, port: 443 },
	];

	function applyPreset(p: typeof presets[0]) {
		host = p.host;
		mode = p.mode;
		if (p.port) port = p.port;
	}

	function syncFromStatus() {
		// Backend overlays storage into status.* when the NDMS profile is
		// disabled, so a single read path works for all three cases:
		// active profile (from NDMS), disabled profile with stored settings
		// (from storage), and brand-new tunnel (all empty → hardcoded
		// defaults via `||`/`??`).
		host = status?.host || '8.8.8.8';
		const statusMode = status?.mode;
		mode = (statusMode === 'icmp' || statusMode === 'connect' || statusMode === 'tls') ? statusMode : 'icmp';
		updateInterval = status?.interval || 10;
		maxFails = status?.maxFails || 3;
		minSuccess = status?.minSuccess || 1;
		timeout = status?.timeout || 5;
		port = status?.port || 443;
		restart = status?.restart ?? true;
	}

	// Sync form from status when modal opens
	let wasOpen = $state(false);
	$effect(() => {
		if (open && !wasOpen) {
			syncFromStatus();
		}
		wasOpen = open;
	});

	async function handleSave() {
		saving = true;
		try {
			const config: NativePingCheckConfig = {
				host,
				mode,
				updateInterval,
				maxFails,
				minSuccess,
				timeout,
				restart,
			};
			if (needsPort) config.port = port;
			await api.configureNativePingCheck(tunnelId, config);
			notifications.success(m.pingcheck_settings_saved());
			onSaved();
		} catch (e) {
			notifyFailure((message) => m.sb_router_common_error({ message }), e);
		} finally {
			saving = false;
		}
	}

	async function handleRemove() {
		removing = true;
		try {
			await api.removeNativePingCheck(tunnelId);
			notifications.success(m.pingcheck_monitoring_disabled_toast());
			onRemoved();
		} catch (e) {
			notifyFailure((message) => m.sb_router_common_error({ message }), e);
		} finally {
			removing = false;
		}
	}

	let busy = $derived(saving || removing);
</script>

<SideDrawer {open} onClose={onclose} title="Pingcheck: {tunnelName}">
	<div class="presets">
		{#each presets as p}
			<button class="preset-btn" onclick={() => applyPreset(p)} disabled={busy}>{p.label}</button>
		{/each}
	</div>

	<div class="form-grid">
		<div class="field">
			<label class="field-label" for="npc-host">{m.pingcheck_host()}</label>
			<input id="npc-host" type="text" class="field-input" bind:value={host} />
		</div>

		<div class="field">
			<label class="field-label" for="npc-mode">{m.pingcheck_method()}</label>
			<Dropdown
				id="npc-mode"
				bind:value={mode}
				options={[
					{ value: 'icmp', label: 'ICMP' },
					{ value: 'connect', label: 'TCP Connect' },
					{ value: 'tls', label: 'TLS' },
				]}
				fullWidth
			/>
		</div>

		{#if needsPort}
			<div class="field">
				<label class="field-label" for="npc-port">{m.pingcheck_port()}</label>
				<input id="npc-port" type="number" class="field-input" bind:value={port} min="1" max="65535" />
			</div>
		{/if}

		<div class="field">
			<label class="field-label" for="npc-interval">{m.pingcheck_interval_sec()}</label>
			<input id="npc-interval" type="number" class="field-input" bind:value={updateInterval} min="3" max="3600" />
			<span class="field-hint">3–3600</span>
		</div>

		<div class="field">
			<label class="field-label" for="npc-maxfails">{m.pingcheck_max_fails()}</label>
			<input id="npc-maxfails" type="number" class="field-input" bind:value={maxFails} min="1" max="10" />
			<span class="field-hint">1–10</span>
		</div>

		<div class="field">
			<label class="field-label" for="npc-minsuccess">{m.pingcheck_min_success()}</label>
			<input id="npc-minsuccess" type="number" class="field-input" bind:value={minSuccess} min="1" max="10" />
			<span class="field-hint">1–10</span>
		</div>

		<div class="field">
			<label class="field-label" for="npc-timeout">{m.pingcheck_timeout_sec()}</label>
			<input id="npc-timeout" type="number" class="field-input" bind:value={timeout} min="1" max="10" />
			<span class="field-hint">1–10</span>
		</div>
	</div>
	<p class="limits-note">{m.pingcheck_limits_note()}</p>

	<div class="restart-row">
		<div class="restart-info">
			<span class="restart-label">{m.pingcheck_restart_label()}</span>
			<span class="restart-hint">{m.pingcheck_restart_hint()}</span>
		</div>
		<FormToggle bind:checked={restart} size="sm" ariaLabel={m.pingcheck_restart_label()} />
	</div>

	{#snippet footer()}
		{#if status?.exists}
			<Button variant="danger" size="md" onclick={handleRemove} disabled={busy} loading={removing}>
				{m.pingcheck_remove()}
			</Button>
		{/if}
		<div class="actions-spacer"></div>
		<Button variant="ghost" size="md" onclick={onclose}>{m.common_cancel()}</Button>
		<Button variant="primary" size="md" onclick={handleSave} disabled={busy} loading={saving}>
			{status?.exists ? m.common_update() : m.common_enable()}
		</Button>
	{/snippet}
</SideDrawer>

<style>
	.presets {
		display: flex;
		flex-wrap: wrap;
		gap: 0.375rem;
		margin-bottom: 0.5rem;
	}

	.preset-btn {
		padding: 0.125rem 0.5rem;
		font-size: 0.75rem;
		font-family: var(--font-mono, monospace);
		border-radius: 10px;
		border: 1px solid var(--color-border);
		background: var(--color-bg-primary);
		color: var(--color-text-muted);
		cursor: pointer;
		transition: all 0.15s ease;
	}

	.preset-btn:hover:not(:disabled) {
		background: var(--color-accent);
		border-color: var(--color-accent);
		color: var(--color-accent-contrast, #ffffff);
	}

	.preset-btn:disabled {
		opacity: 0.5;
		cursor: not-allowed;
	}

	.form-grid {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(140px, 1fr));
		gap: 0.75rem;
	}

	/* В одной сетке с Dropdown (рамка 40px) поля той же высоты, подписи — над
	   полями у всех, иначе рамки в ряду стоят на разной высоте. */
	.form-grid .field-input {
		height: 40px;
	}

	.field {
		display: flex;
		flex-direction: column;
		gap: 0.25rem;
	}

	.field-label {
		font-size: 0.6875rem;
		text-transform: uppercase;
		color: var(--color-text-muted);
	}

	.field-hint {
		font-size: 0.6875rem;
		color: var(--color-text-muted);
		opacity: 0.75;
		font-variant-numeric: tabular-nums;
	}

	.limits-note {
		margin: 0.625rem 0 0;
		font-size: 0.6875rem;
		color: var(--color-text-muted);
		opacity: 0.7;
	}

	.restart-row {
		display: flex;
		justify-content: space-between;
		align-items: center;
		padding: 0.625rem 0.75rem;
		background: var(--color-bg-primary);
		border: 1px solid var(--color-border);
		border-radius: 6px;
		margin-top: 0.5rem;
	}

	.restart-info {
		display: flex;
		flex-direction: column;
		gap: 0.125rem;
	}

	.restart-label {
		font-size: 0.8125rem;
		font-weight: 500;
	}

	.restart-hint {
		font-size: 0.6875rem;
		color: var(--color-text-muted);
	}

	.actions-spacer {
		flex: 1;
	}

	@media (max-width: 640px) {
		.form-grid {
			grid-template-columns: repeat(2, 1fr);
		}
	}
</style>
