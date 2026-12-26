<!-- frontend/src/lib/components/pingcheck/WatchdogCard.svelte -->
<script lang="ts">
	import { StatusDot, VersionBadge, Badge, Button, type StatusDotVariant, type BadgeVariant } from '$lib/components/ui';
	import { TunnelDelaySparkBars } from '$lib/components/tunnels';
	import { Settings, Power, PowerOff, Info, Check, X, RotateCcw, TriangleAlert } from 'lucide-svelte';
	import { formatTime } from '$lib/utils/format';
	import { m } from '$lib/i18n';
	import type { CardStats } from '$lib/utils/pingStats';

	interface Props {
		name: string;
		backend: 'kernel' | 'nativewg';
		awgVersion?: string;
		statusKind: 'alive' | 'recovering' | 'disabled' | 'stopped' | 'warming';
		hasPingcheck: boolean;
		isWatchdog: boolean;
		configLine: string;
		stats: CardStats | null;
		/** Почему время отклика не измерено; пусто — измеряется нормально. */
		latencyNote?: string;
		/** Политики, с которых мониторинг снял туннель до восстановления (F748). */
		policyHolds?: string[];
		onConfigure: () => void;
		onCheckNow: () => void;
		onDisable: () => void;
		onEnable: () => void;
	}

	let { name, backend, awgVersion, statusKind, hasPingcheck, isWatchdog, configLine, stats, latencyNote, policyHolds = [], onConfigure, onCheckNow, onDisable, onEnable }: Props =
		$props();

	const STATUS: Record<Props['statusKind'], { dot: StatusDotVariant; pulse: boolean; badge: BadgeVariant }> = {
		alive: { dot: 'success', pulse: false, badge: 'success' },
		recovering: { dot: 'warning', pulse: true, badge: 'warning' },
		disabled: { dot: 'muted', pulse: false, badge: 'muted' },
		stopped: { dot: 'muted', pulse: false, badge: 'muted' },
		warming: { dot: 'muted', pulse: true, badge: 'muted' },
	};
	const st = $derived(STATUS[statusKind]);
	const statusLabel = $derived.by(() => {
		switch (statusKind) {
			case 'alive':
				return m.pingcheck_status_alive();
			case 'recovering':
				return m.pingcheck_status_recovering();
			case 'disabled':
				return m.pingcheck_status_disabled();
			case 'stopped':
				return m.pingcheck_status_stopped();
			case 'warming':
				return m.pingcheck_status_warming();
		}
	});
	const fmt = (v: number | null) => (v === null ? '—' : `${v}ms`);
	// latency <= 0 у успешной проверки означает «не измерено» (issue #629):
	// печатать «-1ms» нельзя, причина показана отдельной строкой ниже.
	const fmtLat = (v: number) => (v > 0 ? `${v}ms` : '—');
</script>

<div class="wd-card" class:recovering={statusKind === 'recovering'}>
	<!-- Header -->
	<div class="wd-head">
		<div class="wd-head-title">
			<StatusDot variant={st.dot} pulse={st.pulse} size="sm" />
			<span class="wd-name">{name}</span>
		</div>
		<div class="wd-head-meta">
			<VersionBadge kind="backend" value={backend} />
			{#if awgVersion}<VersionBadge kind="awg" value={awgVersion} />{/if}
			{#if isWatchdog}<Badge variant="accent" mono>watchdog</Badge>{/if}
			<span class="wd-status"><Badge variant={st.badge}>{statusLabel}</Badge></span>
		</div>
	</div>

	{#if isWatchdog && stats}
		<!-- Config line -->
		<div class="wd-config">{configLine}</div>
	{/if}

	<!-- Снятие с политик иначе видно только в журнале: туннель просто
	     пропадает из списка политики (F748). Вне блока watchdog: мониторинг
	     выключен, а возврат permit не прошёл — удержание висит и без него. -->
	{#if policyHolds.length > 0}
		<div class="wd-latency-note wd-policy-hold"><TriangleAlert size={13} />{m.pingcheck_policy_holds({ policies: policyHolds.join(', ') })}</div>
	{/if}

	{#if isWatchdog && stats}

		<!-- Stats grid -->
		<div class="wd-stats">
			<div class="wd-stat"><span class="v">{fmt(stats.avgMs)}</span><span class="k">avg</span></div>
			<div class="wd-stat"><span class="v">{stats.failsLabel}</span><span class="k">{m.pingcheck_stat_fails()}</span></div>
			<!-- Kernel-туннель мониторинг не перезапускает (F746): это счётчик
			     попыток, а не рестартов (#1474). NativeWG перезапускает NDMS. -->
			{#if backend === 'kernel'}
				<div class="wd-stat" title={m.pingcheck_stat_attempts_title()}><span class="v"><RotateCcw size={13} />{stats.restarts}</span><span class="k">{m.pingcheck_stat_attempts()}</span></div>
			{:else}
				<div class="wd-stat"><span class="v"><RotateCcw size={13} />{stats.restarts}</span><span class="k">{m.pingcheck_stat_restarts()}</span></div>
			{/if}
			<div class="wd-stat"><span class="v" class:loss={stats.lossPct > 0}>{stats.lossPct}%</span><span class="k">loss</span></div>
		</div>

		<!-- Почему нет цифр: причина одна на туннель, поэтому показывается
		     один раз, а не в каждой строке проверки (issue #629). -->
		{#if latencyNote}
			<div class="wd-latency-note"><Info size={13} />{latencyNote}</div>
		{/if}

		<!-- Last checks -->
		<div class="wd-checks">
			<div class="wd-checks-head">
				<span class="wd-checks-title">{m.pingcheck_last_checks()}</span>
				<span class="wd-minmax" title={m.pingcheck_last_checks_title({ count: stats.history.length })}>
					min {fmt(stats.minMs)} · max {fmt(stats.maxMs)}
				</span>
			</div>
			<div class="wd-bars">
				<TunnelDelaySparkBars history={stats.history} state="ok" maxBars={12} colorPerBar title={m.pingcheck_check_now()} onclick={onCheckNow} />
			</div>
			<div class="wd-log">
				<!-- Без ключа: три строки только для показа, состояния у них нет, а
				     время двух записей бывает одинаковым (провал и лечение в одну
				     секунду, грубые часы роутера) — ключ по нему падал (F751). -->
				{#each stats.recent as e}
					<div class="wd-log-row">
						<span class="ts">{formatTime(e.timestamp)}</span>
						<span class="ico" class:ok={e.success} class:bad={!e.success}>
							{#if e.success}<Check size={13} />{:else}<X size={13} />{/if}
						</span>
						<span class="lat">{e.success ? fmtLat(e.latency) : '—'}</span>
						<span class="note">{e.error}</span>
					</div>
				{/each}
			</div>
		</div>

		<!-- Footer -->
		<div class="wd-foot">
			<Button variant="outline-danger" size="sm" onclick={onDisable}>
				{#snippet iconBefore()}<PowerOff size={14} />{/snippet}
				{m.pingcheck_disable()}
			</Button>
			<Button variant="outline-primary" size="sm" onclick={onConfigure}>
				{#snippet iconBefore()}<Settings size={14} />{/snippet}
				{m.sb_router_common_configure()}
			</Button>
		</div>
	{:else if hasPingcheck}
		<!-- Configured but disabled: re-enable with saved settings -->
		<div class="wd-note">
			<span class="wd-note-text"><PowerOff size={14} /> {m.pingcheck_monitoring_off_note()}</span>
		</div>
		<div class="wd-foot">
			<Button variant="outline-primary" size="sm" onclick={onEnable}>
				{#snippet iconBefore()}<Power size={14} />{/snippet}
				{m.common_enable()}
			</Button>
			<Button variant="outline-primary" size="sm" onclick={onConfigure}>
				{#snippet iconBefore()}<Settings size={14} />{/snippet}
				{m.sb_router_common_configure()}
			</Button>
		</div>
	{:else}
		<!-- No pingcheck -->
		<div class="wd-note">
			<span class="wd-note-text"><Info size={14} /> {m.pingcheck_not_configured_note()}</span>
		</div>
		<div class="wd-foot">
			<Button variant="outline-primary" size="sm" onclick={onConfigure}>
				{#snippet iconBefore()}<Power size={14} />{/snippet}
				{m.common_enable()}
			</Button>
		</div>
	{/if}
</div>

<style>
	.wd-card {
		display: flex;
		flex-direction: column;
		background: var(--color-bg-tertiary);
		border: 1px solid var(--color-border);
		border-radius: 12px;
		overflow: hidden;
		/* Make the card a size container so the header can react to the CARD's
		   width, not the viewport — cards sit in a 2-col grid, so a viewport
		   media-query is the wrong signal (a 1000px viewport gives ~470px cards). */
		container-type: inline-size;
	}
	.wd-card.recovering {
		border-color: var(--color-warning-border);
	}

	/* Header */
	.wd-head {
		display: flex;
		align-items: center;
		gap: 9px;
		padding: 12px 14px;
		border-bottom: 1px solid var(--color-border);
	}
	.wd-head-title {
		display: flex;
		align-items: center;
		gap: 9px;
		min-width: 0;
	}
	.wd-name {
		font-weight: 600;
		font-size: 14px;
		color: var(--color-text-primary);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}
	.wd-head-meta {
		display: flex;
		align-items: center;
		gap: 6px;
		flex: 1;
		min-width: 0;
		flex-wrap: wrap;
	}
	.wd-status { margin-left: auto; }

	/* Stack name (row 1) above badges+status (row 2) once the card is too
	   narrow for a comfortable single row. Threshold 460px = measured worst-case
	   header width (~453px: longest name + NativeWG + AWG version + watchdog +
	   «восстановление») + small headroom. */
	@container (max-width: 460px) {
		.wd-head {
			flex-direction: column;
			align-items: stretch;
			gap: 8px;
		}
	}

	/* Config line */
	.wd-config {
		padding: 8px 14px;
		/* Полный URL проверки без пробелов (F749) не влезает в узкую карточку. */
		overflow-wrap: anywhere;
		font-family: var(--font-mono);
		font-size: 11px;
		line-height: 1.6;
		color: var(--color-text-muted);
		border-bottom: 1px solid var(--color-border);
	}

	.wd-latency-note {
		display: flex;
		align-items: flex-start;
		gap: 6px;
		padding: 8px 14px;
		font-size: 11px;
		line-height: 1.5;
		color: var(--color-text-muted);
		border-bottom: 1px solid var(--color-border);
	}

	.wd-policy-hold {
		color: var(--color-warning);
	}

	.wd-latency-note :global(svg) {
		flex-shrink: 0;
		margin-top: 1px;
	}

	/* Stats grid */
	.wd-stats {
		display: grid;
		grid-template-columns: repeat(4, 1fr);
		border-bottom: 1px solid var(--color-border);
	}
	.wd-stat {
		padding: 9px 6px;
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: 2px;
		border-right: 1px solid color-mix(in srgb, var(--color-border) 55%, transparent);
	}
	.wd-stat:last-child { border-right: none; }
	.wd-stat .v {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		gap: 3px;
		font-family: var(--font-mono);
		font-size: 15px;
		font-weight: 600;
		color: var(--color-text-primary);
	}
	.wd-stat .v.loss { color: var(--color-error); }
	.wd-stat .k {
		font-size: 10px;
		text-transform: uppercase;
		letter-spacing: 0.04em;
		color: var(--color-text-muted);
	}

	/* Last checks */
	.wd-checks { padding: 12px 14px; flex: 1; }
	.wd-checks-head {
		display: flex;
		align-items: baseline;
		justify-content: space-between;
		margin-bottom: 6px;
	}
	.wd-checks-title {
		font-size: 10px;
		font-weight: 600;
		text-transform: uppercase;
		letter-spacing: 0.05em;
		color: var(--color-text-muted);
	}
	.wd-minmax {
		font-family: var(--font-mono);
		font-size: 11px;
		color: var(--color-text-muted);
	}
	.wd-bars {
		display: flex;
		align-items: flex-end;
		height: 38px;
		margin-bottom: 12px;
		padding: 2px;
		background: color-mix(in srgb, var(--color-border) 22%, transparent);
		border-radius: 4px;
	}
	.wd-bars :global(.tunnel-delay-spark) {
		flex: 1;
		height: 100%;
		gap: 2px;
	}
	.wd-log { display: flex; flex-direction: column; }
	.wd-log-row {
		display: flex;
		align-items: center;
		gap: 10px;
		padding: 4px 0;
		font-family: var(--font-mono);
		font-size: 11px;
		border-top: 1px solid color-mix(in srgb, var(--color-border) 45%, transparent);
	}
	.wd-log-row:first-child { border-top: none; }
	.wd-log-row .ts { color: var(--color-text-muted); min-width: 56px; }
	.wd-log-row .ico { display: inline-flex; align-items: center; }
	.wd-log-row .ico.ok { color: var(--color-success); }
	.wd-log-row .ico.bad { color: var(--color-error); }
	.wd-log-row .lat { color: var(--color-text-primary); min-width: 52px; }
	.wd-log-row .note { color: var(--color-text-muted); font-style: italic; }

	/* Footer */
	.wd-foot {
		padding: 10px 14px;
		border-top: 1px solid var(--color-border);
		display: flex;
		justify-content: flex-end;
		gap: 8px;
	}

	/* No-pingcheck note */
	.wd-note {
		padding: 16px 14px;
		flex: 1;
		font-size: 12px;
		color: var(--color-text-muted);
	}
	.wd-note-text { display: inline-flex; align-items: center; gap: 6px; }
</style>
