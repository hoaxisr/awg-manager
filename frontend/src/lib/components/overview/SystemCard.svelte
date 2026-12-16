<!-- «Обзор» → Система: CPU и память из system:stats, версия и прошивка из systemInfo. -->
<script lang="ts">
	import { systemStats } from '$lib/stores/systemStats';
	import { systemInfo } from '$lib/stores/system';
	import { updateAvailable } from '$lib/stores/updateAvailable';
	import { formatBytes, formatDuration } from '$lib/utils/format';
	import { m } from '$lib/i18n';

	const s = $derived($systemStats);
	const info = $derived($systemInfo.data);
	const memUsedPct = $derived(
		s && s.memTotalKb > 0 ? Math.round(((s.memTotalKb - s.memAvailableKb) / s.memTotalKb) * 100) : 0,
	);
</script>

<dl class="rows">
	<dt>{m.overview_system_cpu()}</dt>
	<dd>{s?.cpuPercent === undefined || s?.cpuPercent === null ? '—' : `${Math.round(s.cpuPercent)} %`}</dd>

	<dt>{m.overview_system_router_ram()}</dt>
	<dd class="mem">
		{#if s}
			<span>{formatBytes((s.memTotalKb - s.memAvailableKb) * 1024, 0)} / {formatBytes(s.memTotalKb * 1024, 0)}</span>
			<span class="bar" role="progressbar" aria-valuemin="0" aria-valuemax="100" aria-valuenow={memUsedPct} aria-label={m.overview_system_router_ram()}>
				<span class="fill" style:width="{memUsedPct}%"></span>
			</span>
		{:else}—{/if}
	</dd>

	<dt>{m.overview_system_daemon_ram()}</dt>
	<dd>{s ? formatBytes(s.daemonRssKb * 1024, 1) : '—'}</dd>

	<dt>{m.overview_system_uptime()}</dt>
	<dd>{s ? m.overview_system_uptime_value({ router: formatDuration(s.uptimeSec), daemon: formatDuration(s.daemonUptimeSec) }) : '—'}</dd>

	<dt>{m.overview_system_version()}</dt>
	<dd>
		<span>v{info?.version ?? ''}</span>
		{#if $updateAvailable}<a href="/settings?tab=updates">{m.overview_system_update()}</a>{/if}
	</dd>

	<dt>{m.overview_system_firmware()}</dt>
	<dd>{[s?.model, info?.firmwareVersion].filter(Boolean).join(' · ') || '—'}</dd>
</dl>

<style>
	.rows {
		display: grid;
		grid-template-columns: max-content 1fr;
		gap: 0.5rem 1rem;
		margin: 0;
	}
	dt {
		color: var(--color-text-muted);
	}
	dd {
		display: flex;
		align-items: center;
		gap: 0.5rem;
		margin: 0;
	}
	.mem {
		flex-wrap: wrap;
	}
	.bar {
		flex: 1;
		min-width: 6rem;
		height: 6px;
		overflow: hidden;
		border-radius: 3px;
		background: var(--color-bg-tertiary);
	}
	.fill {
		display: block;
		height: 100%;
		background: var(--color-accent);
	}
	a {
		color: var(--color-accent);
	}
</style>
