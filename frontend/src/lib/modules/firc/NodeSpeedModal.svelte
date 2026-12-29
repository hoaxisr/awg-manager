<!-- Замер скорости узла: выбор узла, этап и итог в общем окне замера. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import SpeedWindow, { type SpeedMetric } from '$lib/components/tunnels/speed/SpeedWindow.svelte';
	import { LoadingSpinner } from '$lib/components/layout';
	import { Dropdown } from '$lib/components/ui';
	import { locale, m } from '$lib/i18n';
	import Notice from '$lib/components/routing/Notice.svelte';
	import { errorView, withoutUrls } from './errors';
	import { titleOf } from './tunnelCards';
	import { NodeSpeedRun, type SpeedPhase } from './nodeSpeedRun.svelte';
	import type { TunnelConfig } from './tunnelTypes';

	interface Props {
		tunnel: TunnelConfig;
		/** Узлы, которые можно замерить. */
		nodes: { key: string; name: string }[];
		/** Выбранный заранее. */
		chosen?: string;
		/** Закрыли: итог пора перечитать. */
		onclose: () => void;
	}

	let { tunnel, nodes, chosen, onclose }: Props = $props();

	// Окно открывают заново для каждого туннеля.
	// svelte-ignore state_referenced_locally
	const run = new NodeSpeedRun(tunnel);
	// svelte-ignore state_referenced_locally
	let key = $state(chosen ?? nodes[0]?.key ?? '');
	onMount(() => run.watch());

	const PHASES: Record<SpeedPhase, () => string> = {
		preparing: m.m_proxy_speed_preparing,
		download: m.tunnel_speed_download,
		upload: m.tunnel_speed_upload,
		finishing: m.m_proxy_speed_finishing,
	};

	const mbps = (v: number | null | undefined) => (v == null ? undefined : v.toLocaleString(locale.current, { maximumFractionDigits: 1 }));
	const metrics = $derived<SpeedMetric[]>([
		{ name: m.tunnel_speed_download(), value: mbps(run.result?.down), unit: m.tunnel_speed_mbps(), color: 'var(--ndwu-color-brand-40)', now: run.phase === 'download' },
		{ name: m.tunnel_speed_upload(), value: mbps(run.result?.up), unit: m.tunnel_speed_mbps(), color: 'var(--color-success)', now: run.phase === 'upload' },
	]);
	const whys = $derived([run.result?.downWhy, run.result?.upWhy].flatMap((w) => (w ? [withoutUrls(w)] : [])));
	const refusal = $derived(run.error === null ? null : errorView(run.error));
	const running = $derived(run.phase !== null);
	/** Живой скорости `fircd` не даёт: шкала встаёт по итогу. */
	const gauge = $derived(running ? null : (run.result?.down ?? null));
</script>

<SpeedWindow
	title={m.tunnel_speed_title({ name: titleOf(tunnel) })}
	{onclose}
	blocked={run.iperf === true ? undefined : blocked}
	{metrics}
	{gauge}
	color="var(--ndwu-color-brand-40)"
	big={gauge === null ? undefined : mbps(gauge)}
	phase={run.phase ? PHASES[run.phase]() : undefined}
	{running}
	startLabel={run.result || run.error ? m.tunnel_speed_again() : m.tunnel_speed_start()}
	onstart={key ? () => void run.start(key) : undefined}
	onstop={() => void run.stop()}
>
	{#snippet below()}
		{#if refusal}<Notice tone="error" details={refusal.details}>{refusal.text}</Notice>{/if}
		{#each whys as why, i (i)}<Notice tone="error">{why}</Notice>{/each}
		<div class="node">
			<Dropdown
				label={m.m_proxy_node()}
				value={key}
				options={nodes.map((n) => ({ value: n.key, label: n.name }))}
				disabled={running}
				onchange={(v) => (key = v)}
				fullWidth
			/>
		</div>
	{/snippet}
</SpeedWindow>

{#snippet blocked()}
	{#if run.iperf === false}
		<p class="kv-plate">{m.tunnel_speed_no_iperf()}</p>
		<pre>opkg update && opkg install iperf3</pre>
	{:else if refusal}
		<Notice tone="error" details={refusal.details}>{refusal.text}</Notice>
	{:else}
		<LoadingSpinner />
	{/if}
{/snippet}

<style>
	.node {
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
