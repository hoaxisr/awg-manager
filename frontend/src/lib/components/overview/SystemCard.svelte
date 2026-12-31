<!-- «Обзор» → Система: как «О системе» у роутера. Замеры — поток `system.stats`, версия, модель
     и прошивка — `/api/system`. Чего ядро не прочитало, то «—»; нет датчика — нет и строки. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { onStream } from '$lib/api/events';
	import { system } from '$lib/api/tunnels';
	import { LoadError } from '$lib/components/layout';
	import { KvRow, Meter, SparkBars, TEMP, TempScale } from '$lib/components/ui';
	import { modules, moduleTitle } from '$lib/stores/modules';
	import { systemStats, watchSystemStats } from '$lib/stores/systemStats.svelte';
	import { formatUptimeClock } from '$lib/utils/format';
	import { Loaded } from '$lib/utils/loaded.svelte';
	import { UPDATES_HREF } from '$lib/utils/settingsLink';
	import { m, locale } from '$lib/i18n';
	import UpdateNote from './UpdateNote.svelte';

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
			{ c: s?.cpuTempC, label: m.overview_system_temp_cpu() },
			{ c: s?.wifi24TempC, label: m.overview_system_temp_wifi24() },
			{ c: s?.wifi5TempC, label: m.overview_system_temp_wifi5() },
		].flatMap(({ c, label }) => (c === undefined ? [] : [{ c, label }])),
	);
	// По убыванию; непрочитанное — в конце, прочерком.
	const parts = $derived(
		s
			? [
					{ key: '', name: m.overview_system_panel(), kb: s.rssKb },
					...s.modules.map((x) => ({ key: x.name, name: moduleTitle($modules.data, x.name, locale.current), kb: x.rssKb })),
				].sort((a, b) => (b.kb ?? -1) - (a.kb ?? -1))
			: [],
	);
	const largest = $derived(parts[0]?.kb ?? 0);
	const totals = $derived(s?.history.totalKb ?? []);

	const mb = (kb: number, digits = 0) =>
		(kb / 1024).toLocaleString(locale.current, { minimumFractionDigits: digits, maximumFractionDigits: digits });
	const uptime = (sec: number | undefined) => (sec === undefined ? '—' : formatUptimeClock(sec));
</script>

{#snippet spark(label: string, values: number[], max: number, value: string)}
	<KvRow {label}><SparkBars {values} {max} {label} /><span class="num">{value}</span></KvRow>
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
	<KvRow label={m.overview_system_uptime()} value={uptime(s?.uptimeSec)} />

	{#if temps.length}
		<h3>{m.overview_system_temp()}</h3>
		{#each temps as t (t.label)}
			{@const text = m.overview_system_temp_value({ v: t.c })}
			<div class="row temp">
				<span class="name">{t.label}</span>
				<TempScale value={t.c} label={t.label} {text} />
				<span class="val" class:hot={t.c >= TEMP.hot}>{text}</span>
			</div>
		{/each}
	{/if}

	<h3>{m.overview_system_section_mgr()}</h3>
	<KvRow label={m.overview_system_version()}>
		{#if info.data}<a href={UPDATES_HREF}>{info.data.version}</a>{:else}—{/if}
		<UpdateNote />
	</KvRow>
	<KvRow label={m.overview_system_core_uptime()} value={uptime(s?.coreUptimeSec)} />
	{@render spark(
		m.overview_system_memory(),
		totals,
		Math.max(0, ...totals) * 1.25,
		s?.totalKb === undefined ? '—' : m.overview_system_mb({ v: mb(s.totalKb, 1) }),
	)}
	{#each parts as p (p.key)}
		<div class="row part">
			<span class="name">{p.name}</span>
			<Meter share={p.kb === undefined || !largest ? 0 : Math.max(0.02, p.kb / largest)} />
			<span class="val">{p.kb === undefined ? '—' : m.overview_system_mb({ v: mb(p.kb, 1) })}</span>
		</div>
	{/each}

	<h3>{m.overview_system_section_device()}</h3>
	<KvRow label={m.overview_system_model()} value={info.data?.model ?? '—'} />
	<KvRow label={m.overview_system_os()} value={info.data?.firmware ?? '—'} />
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
	.sys :global(.kv-row) {
		grid-template-columns: 140px minmax(0, 1fr);
	}
	a {
		color: var(--color-accent);
	}
	/* График уступает место числу: значение не уходит на вторую строку. */
	.sys :global(.kv-value svg) {
		flex: 1 1 40px;
		min-width: 0;
		max-width: 160px;
	}
	.num {
		white-space: nowrap;
	}
	.row {
		display: grid;
		grid-template-columns: 140px minmax(0, 1fr) 64px;
		gap: 12px;
		align-items: center;
	}
	.temp {
		min-height: 34px;
		font-size: 14px;
	}
	.part {
		min-height: 26px;
		font-size: 13px;
	}
	.name {
		overflow-wrap: anywhere;
		color: var(--color-text-muted);
	}
	.part .name {
		padding-left: 12px;
	}
	.val {
		text-align: right;
		white-space: nowrap;
		font-variant-numeric: tabular-nums;
	}
	.hot {
		color: var(--color-error);
		font-weight: 500;
	}
	@container (max-width: 400px) {
		.sys :global(.kv-row) {
			grid-template-columns: 112px minmax(0, 1fr);
		}
		.sys :global(.kv-value svg) {
			max-width: 80px;
		}
		.row {
			grid-template-columns: 112px minmax(0, 1fr) 58px;
			gap: 10px;
		}
	}
</style>
