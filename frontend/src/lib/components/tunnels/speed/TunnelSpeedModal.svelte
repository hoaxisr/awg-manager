<!-- Окно «Скорость»: задержка, приём и отдача через туннель. Закрыли — замер прерван. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { getSpeedtest } from '$lib/api/speedtest';
	import type { TunnelOwner } from '$lib/api/tunnels';
	import { LoadError, LoadingSpinner, SaveError } from '$lib/components/layout';
	import { Button, Dropdown } from '$lib/components/ui';
	import { formatHourMinute } from '$lib/utils/format';
	import { Loaded } from '$lib/utils/loaded.svelte';
	import { locale, m } from '$lib/i18n';
	import { SpeedRun } from './run.svelte';
	import SpeedWindow, { type SpeedMetric } from './SpeedWindow.svelte';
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

	const rate = (v: number | undefined) => (v === undefined ? undefined : mbps(v));
	const metrics = $derived<SpeedMetric[]>([
		{ name: m.tunnel_status_latency(), value: run.latency?.toLocaleString(locale.current), unit: m.tunnel_speed_ms(), color: null, now: run.phase === 'ping' },
		{ name: m.tunnel_speed_download(), value: rate(run.rates.download), unit: m.tunnel_speed_mbps(), color: COLORS.download, now: live === 'download' },
		{ name: m.tunnel_speed_upload(), value: rate(run.rates.upload), unit: m.tunnel_speed_mbps(), color: COLORS.upload, now: live === 'upload' },
	]);
	const ready = $derived(!info.error && info.data?.available === true);
	const phase = $derived(
		live === 'download' ? m.tunnel_speed_download() : live === 'upload' ? m.tunnel_speed_upload() : running ? m.tunnel_speed_ping() : undefined,
	);
</script>

<SpeedWindow
	title={m.tunnel_speed_title({ name: tunnel.name })}
	{onclose}
	blocked={ready ? undefined : blocked}
	{metrics}
	gauge={live && (run.rates[live] ?? 0)}
	color={live ? COLORS[live] : ''}
	big={live ? mbps(run.rates[live] ?? 0) : undefined}
	{phase}
	{running}
	startLabel={run.finishedAt || run.error ? m.tunnel_speed_again() : m.tunnel_speed_start()}
	onstart={start}
	onstop={() => void run.stop()}
>
	{#snippet below()}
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
	{/snippet}
	{#snippet extra()}
		{#if info.data?.available === false}
			<Button variant="secondary" onclick={() => void info.reload()}>{m.diag_again()}</Button>
		{/if}
	{/snippet}
</SpeedWindow>

{#snippet blocked()}
	{#if info.error}
		<LoadError title={m.tunnel_speed_unready()} error={info.error} onretry={() => info.reload()} />
	{:else if !info.data}
		<LoadingSpinner />
	{:else}
		<p class="kv-plate">{m.tunnel_speed_no_iperf()}</p>
		<pre>opkg update && opkg install iperf3</pre>
	{/if}
{/snippet}

<style>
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
</style>
