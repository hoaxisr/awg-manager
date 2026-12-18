<!-- «Обзор» → Система: как «О системе» у роутера. ЦП/ОЗУ/температуры/uptime из system:stats, версия и прошивка из systemInfo. -->
<script lang="ts">
	import { systemStats } from '$lib/stores/systemStats';
	import { systemInfo } from '$lib/stores/system';
	import { updateAvailable } from '$lib/stores/updateAvailable';
	import { formatUptimeClock } from '$lib/utils/format';
	import { SparkBars } from '$lib/components/ui';
	import { readTunnelMobileLayout, subscribeTunnelMobileLayout } from '$lib/constants/singboxLayout';
	import { m, locale } from '$lib/i18n';

	let mobile = $state(readTunnelMobileLayout());
	$effect(() => subscribeTunnelMobileLayout((v) => (mobile = v)));
	const sparkWidth = $derived(mobile ? 100 : 160);

	const s = $derived($systemStats);
	const info = $derived($systemInfo.data);

	const mb = (kb: number, digits = 0) =>
		(kb / 1024).toLocaleString(locale.current, { minimumFractionDigits: digits, maximumFractionDigits: digits });
	const memUsedKb = $derived(s ? s.memTotalKb - s.memAvailableKb : 0);
	const memPct = $derived(s && s.memTotalKb > 0 ? Math.round((memUsedKb / s.memTotalKb) * 100) : 0);
	const rssMax = $derived(s ? Math.max(0, ...s.rssHistoryKb) * 1.25 : 0);
	const memPctHistory = $derived(
		s && s.memTotalKb > 0 ? s.memUsedHistoryKb.map((kb) => (kb / s.memTotalKb) * 100) : [],
	);
	const temps = $derived(
		s
			? [
					s.cpuTempC !== undefined ? m.overview_system_temp_cpu({ v: Math.round(s.cpuTempC) }) : '',
					s.wifi24TempC !== undefined ? m.overview_system_temp_wifi24({ v: Math.round(s.wifi24TempC) }) : '',
					s.wifi5TempC !== undefined ? m.overview_system_temp_wifi5({ v: Math.round(s.wifi5TempC) }) : '',
				].filter(Boolean)
			: [],
	);
</script>

<div class="sys">
	<h3>{m.overview_system_section_state()}</h3>
	<dl>
		<dt>{m.overview_system_cpu()}</dt>
		<dd>
			<SparkBars values={s?.cpuHistory ?? []} max={100} label={m.overview_system_cpu()} width={sparkWidth} />
			<span>{s?.cpuPercent === undefined || s?.cpuPercent === null ? '—' : `${Math.round(s.cpuPercent)}%`}</span>
		</dd>

		<dt>{m.overview_system_ram()}</dt>
		<dd>
			<SparkBars values={memPctHistory} max={100} label={m.overview_system_ram()} width={sparkWidth} />
			<span>{s ? m.overview_system_ram_value({ pct: memPct, used: mb(memUsedKb), total: mb(s.memTotalKb) }) : '—'}</span>
		</dd>

		{#if temps.length}
			<dt>{m.overview_system_temp()}</dt>
			<dd>{temps.join(' · ')}</dd>
		{/if}

		<dt>{m.overview_system_uptime()}</dt>
		<dd>{s ? formatUptimeClock(s.uptimeSec) : '—'}</dd>
	</dl>

	<h3>{m.overview_system_section_mgr()}</h3>
	<dl>
		<dt>{m.overview_system_version()}</dt>
		<dd>
			<span>{info?.version ?? '—'}</span>
			{#if $updateAvailable}
				<a href="/settings?tab=updates">{m.overview_system_update()}</a>
			{:else}
				{m.overview_system_no_update()}
			{/if}
		</dd>

		<dt>{m.overview_system_panel_ram()}</dt>
		<dd>
			<SparkBars values={s?.rssHistoryKb ?? []} max={rssMax} label={m.overview_system_panel_ram()} width={sparkWidth} />
			<span>{s ? m.overview_system_mb({ v: mb(s.daemonRssKb, 1) }) : '—'}</span>
		</dd>

		<dt>{m.overview_system_daemon_uptime()}</dt>
		<dd>{s ? formatUptimeClock(s.daemonUptimeSec) : '—'}</dd>
	</dl>

	<h3>{m.overview_system_section_device()}</h3>
	<dl>
		<dt>{m.overview_system_model()}</dt>
		<dd>{s?.model ?? '—'}</dd>

		<dt>{m.overview_system_os()}</dt>
		<dd>{info?.firmwareVersion || '—'}</dd>
	</dl>
</div>

<style>
	h3 {
		margin: 1rem 0 0.5rem;
		padding-top: 0.875rem;
		border-top: 1px solid var(--color-border);
		font-size: 0.875rem;
		font-weight: 700;
	}
	h3:first-child {
		margin-top: 0;
		padding-top: 0;
		border-top: 0;
	}
	dl {
		display: grid;
		grid-template-columns: 170px 1fr;
		margin: 0;
	}
	dt,
	dd {
		display: flex;
		align-items: center;
		gap: 0.5rem;
		min-height: 34px;
		margin: 0;
	}
	dt {
		color: var(--color-text-muted);
	}
	a {
		color: var(--color-accent);
	}
	@media (max-width: 760px) {
		dl {
			grid-template-columns: 120px 1fr;
		}
	}
</style>
