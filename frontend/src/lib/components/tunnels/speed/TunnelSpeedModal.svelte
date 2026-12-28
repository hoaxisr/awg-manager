<!-- Окно «Скорость»: задержка, приём и отдача через туннель. Закрыли — замер прерван. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { getSpeedtest } from '$lib/api/speedtest';
	import type { TunnelOwner } from '$lib/api/tunnels';
	import { LoadError, LoadingSpinner, SaveError } from '$lib/components/layout';
	import { Button, Dropdown, Modal } from '$lib/components/ui';
	import { formatHourMinute } from '$lib/utils/format';
	import { Loaded } from '$lib/utils/loaded.svelte';
	import { locale, m } from '$lib/i18n';
	import { SpeedRun } from './run.svelte';
	import SpeedGauge from './SpeedGauge.svelte';
	import { SERVERS, serverOptions } from './servers';

	interface Props {
		tunnel: { id: string; name: string };
		/** Не свой туннель ядра — чей. */
		owner?: TunnelOwner;
		onclose: () => void;
	}

	let { tunnel, owner, onclose }: Props = $props();

	const info = new Loaded(getSpeedtest);
	// Окно открывают заново для каждого туннеля.
	// svelte-ignore state_referenced_locally
	const run = new SpeedRun(tunnel.id, owner);
	onMount(() => {
		void info.reload();
		return run.watch();
	});

	let host = $state(SERVERS[0].host);
	const running = $derived(run.phase !== 'idle');
	const live = $derived(run.phase === 'download' || run.phase === 'upload' ? run.phase : null);
	const COLORS = { download: 'var(--ndwu-color-brand-40)', upload: 'var(--color-success)' };

	const mbps = (v: number) => v.toLocaleString(locale.current, { maximumFractionDigits: 1 });
	const start = () => void run.start(SERVERS.find((s) => s.host === host)!);
</script>

{#snippet metric(name: string, value: string | undefined, unit: string, color: string | null, now: boolean)}
	<div class="metric" class:now>
		<span class="name">{#if color}<i style:background={color}></i>{/if}{name}</span>
		<span class="num">{value ?? '—'}{#if value}<small>{unit}</small>{/if}</span>
	</div>
{/snippet}

<Modal open title={m.tunnel_speed_title({ name: tunnel.name })} {onclose}>
	{#if info.error}
		<LoadError title={m.tunnel_speed_unready()} error={info.error} onretry={() => info.reload()} />
	{:else if !info.data}
		<LoadingSpinner />
	{:else if !info.data.available}
		<p class="kv-plate">{m.tunnel_speed_no_iperf()}</p>
		<pre>opkg update && opkg install iperf3</pre>
	{:else}
		<div class="metrics">
			{@render metric(m.tunnel_status_latency(), run.latency?.toLocaleString(locale.current), m.tunnel_speed_ms(), null, run.phase === 'ping')}
			{@render metric(m.tunnel_speed_download(), run.rates.download === undefined ? undefined : mbps(run.rates.download), m.tunnel_speed_mbps(), COLORS.download, live === 'download')}
			{@render metric(m.tunnel_speed_upload(), run.rates.upload === undefined ? undefined : mbps(run.rates.upload), m.tunnel_speed_mbps(), COLORS.upload, live === 'upload')}
		</div>
		<SpeedGauge value={live && (run.rates[live] ?? 0)} color={live ? COLORS[live] : ''}>
			{#if live}
				<b class="big">{mbps(run.rates[live] ?? 0)}</b>
				<span class="kv-muted">{m.tunnel_speed_mbps()}</span>
				<span class="phase" role="status">{live === 'download' ? m.tunnel_speed_download() : m.tunnel_speed_upload()}</span>
			{:else if running}
				<span class="phase" role="status">{m.tunnel_speed_ping()}</span>
			{:else}
				<button class="go" onclick={start}>{run.finishedAt || run.error ? m.tunnel_speed_again() : m.tunnel_speed_start()}</button>
			{/if}
		</SpeedGauge>
		{#if run.error}<SaveError title={m.tunnel_speed_failed()} error={run.error} />{/if}
		<div class="server">
			<Dropdown
				label={m.tunnel_speed_server()}
				value={host}
				options={serverOptions(locale.current)}
				disabled={running}
				onchange={(v) => (host = v)}
				hint={run.finishedAt ? m.tunnel_speed_at({ time: formatHourMinute(run.finishedAt) }) : m.tunnel_speed_hint()}
				fullWidth
			/>
		</div>
	{/if}
	{#snippet actions()}
		{#if running}
			<Button variant="secondary" onclick={() => void run.stop()}>{m.tunnel_speed_stop()}</Button>
		{:else}
			{#if info.data?.available === false}
				<Button variant="secondary" onclick={() => void info.reload()}>{m.diag_again()}</Button>
			{/if}
			<Button variant="secondary" onclick={onclose}>{m.common_close()}</Button>
		{/if}
	{/snippet}
</Modal>

<style>
	.metrics {
		display: grid;
		grid-template-columns: repeat(3, 1fr);
		margin-bottom: 20px;
	}

	.metric {
		display: grid;
		align-content: start;
		gap: 4px;
		justify-items: center;
	}

	.metric + .metric {
		border-left: 1px solid var(--color-border);
	}

	.name {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		font-size: 12px;
		color: var(--color-text-muted);
	}

	.now .name {
		color: var(--color-text-primary);
		font-weight: 500;
	}

	i {
		width: 8px;
		height: 8px;
		border-radius: 50%;
	}

	.num {
		font-size: 24px;
		font-weight: 500;
		font-variant-numeric: tabular-nums;
		white-space: nowrap;
	}

	small {
		margin-left: 4px;
		font-size: 12px;
		font-weight: 400;
		color: var(--color-text-muted);
	}

	.big {
		font-size: 48px;
		font-weight: 500;
		line-height: 1;
		font-variant-numeric: tabular-nums;
	}

	.phase {
		margin-top: 10px;
		font-size: 14px;
		font-weight: 500;
	}

	.go {
		width: 132px;
		height: 132px;
		border: 0;
		border-radius: 50%;
		background: var(--color-accent);
		color: var(--color-accent-contrast);
		font: inherit;
		font-size: 20px;
		font-weight: 500;
		cursor: pointer;
	}

	.go:hover {
		background: var(--color-accent-hover);
	}

	.server {
		margin-top: 20px;
	}

	pre {
		margin-top: 12px;
		padding: 12px;
		background: var(--color-bg-hover);
		border-radius: var(--radius-sm);
		white-space: pre-wrap;
	}

	@media (max-width: 480px) {
		.num {
			font-size: 20px;
		}

		small {
			display: block;
			margin: 0;
			text-align: center;
		}
	}
</style>
