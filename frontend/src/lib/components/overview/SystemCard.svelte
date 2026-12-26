<!-- «Обзор» → Система: как «О системе» у роутера. Замеры — поток `system.stats`, версия, модель
     и прошивка — `/api/system`. Чего ядро не прочитало, то «—»; нет датчика — нет и строки. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { onStream } from '$lib/api/events';
	import { system } from '$lib/api/tunnels';
	import { LoadError } from '$lib/components/layout';
	import { SparkBars } from '$lib/components/ui';
	import { systemStats, watchSystemStats } from '$lib/stores/systemStats.svelte';
	import { formatUptimeClock } from '$lib/utils/format';
	import { Loaded } from '$lib/utils/loaded.svelte';
	import { UPDATES_HREF } from '$lib/utils/settingsLink';
	import { m, locale } from '$lib/i18n';

	const info = new Loaded(system);

	onMount(() => {
		const offs = [watchSystemStats(), onStream('connected', () => void info.reload())];
		void info.reload();
		return () => offs.forEach((off) => off());
	});

	const s = $derived(systemStats.data);
	const total = $derived(s?.memTotalKb);
	const used = $derived(total !== undefined && s?.memAvailableKb !== undefined ? total - s.memAvailableKb : undefined);
	const memHistory = $derived(total ? s!.history.memUsedKb.map((kb) => (kb / total) * 100) : []);
	const temps = $derived(
		[
			[s?.cpuTempC, m.overview_system_temp_cpu],
			[s?.wifi24TempC, m.overview_system_temp_wifi24],
			[s?.wifi5TempC, m.overview_system_temp_wifi5],
		] as const,
	);
	const tempText = $derived(temps.flatMap(([v, text]) => (v === undefined ? [] : [text({ v })])).join(' · '));

	const mb = (kb: number, digits = 0) =>
		(kb / 1024).toLocaleString(locale.current, { minimumFractionDigits: digits, maximumFractionDigits: digits });
	const uptime = (sec: number | undefined) => (sec === undefined ? '—' : formatUptimeClock(sec));
</script>

{#snippet row(label: string, value: string)}
	<div class="kv-row">
		<span class="kv-label">{label}</span>
		<span class="kv-value">{value}</span>
	</div>
{/snippet}

{#snippet spark(label: string, values: number[], max: number, value: string)}
	<div class="kv-row">
		<span class="kv-label">{label}</span>
		<span class="kv-value"><SparkBars {values} {max} {label} />{value}</span>
	</div>
{/snippet}

<div class="sys">
	{#if info.error && !info.data}
		<LoadError title={m.overview_system_load_error()} error={info.error} onretry={() => info.reload()} />
	{/if}

	<h3>{m.overview_system_section_state()}</h3>
	{@render spark(m.overview_system_cpu(), s?.history.cpu ?? [], 100, s?.cpuPercent === undefined ? '—' : `${s.cpuPercent}%`)}
	{@render spark(
		m.overview_system_ram(),
		memHistory,
		100,
		used === undefined || !total ? '—' : m.overview_system_ram_value({ pct: Math.round((used / total) * 100), used: mb(used), total: mb(total) }),
	)}
	{#if tempText}
		{@render row(m.overview_system_temp(), tempText)}
	{/if}
	{@render row(m.overview_system_uptime(), uptime(s?.uptimeSec))}

	<h3>{m.overview_system_section_mgr()}</h3>
	<div class="kv-row">
		<span class="kv-label">{m.overview_system_version()}</span>
		<span class="kv-value">
			{#if info.data}<a href={UPDATES_HREF}>{info.data.version}</a>{:else}—{/if}
		</span>
	</div>
	{@render spark(
		m.overview_system_panel_ram(),
		s?.history.rssKb ?? [],
		Math.max(0, ...(s?.history.rssKb ?? [])) * 1.25,
		s?.rssKb === undefined ? '—' : m.overview_system_mb({ v: mb(s.rssKb, 1) }),
	)}
	{@render row(m.overview_system_core_uptime(), uptime(s?.coreUptimeSec))}

	<h3>{m.overview_system_section_device()}</h3>
	{@render row(m.overview_system_model(), info.data?.model ?? '—')}
	{@render row(m.overview_system_os(), info.data?.firmware ?? '—')}
</div>

<style>
	.sys {
		container-type: inline-size;
	}
	h3 {
		margin: 1rem 0 0.5rem;
		padding-top: 0.875rem;
		border-top: 1px solid var(--color-border);
		font-size: 0.875rem;
		font-weight: 700;
	}
	h3:first-of-type {
		margin-top: 0;
		padding-top: 0;
		border-top: 0;
	}
	.kv-row {
		grid-template-columns: 140px minmax(0, 1fr);
	}
	.kv-value a {
		color: var(--color-accent);
	}
	@container (max-width: 400px) {
		.kv-row {
			grid-template-columns: 112px minmax(0, 1fr);
		}
		.sys :global(svg) {
			width: 80px;
		}
	}
</style>
