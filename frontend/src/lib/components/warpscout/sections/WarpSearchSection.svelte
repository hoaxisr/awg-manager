<!-- Содержимое шага «Поиск узлов»: ход поиска, запуск и остановка, «Дополнительно». -->
<script lang="ts">
	import { Play, Square } from 'lucide-svelte';
	import { api } from '$lib/api/client';
	import { m } from '$lib/i18n';
	import { SaveError } from '$lib/components/layout';
	import { Badge, Button, Input, RadioGroup } from '$lib/components/ui';
	import type { WarpScanStatus } from '$lib/types/warpscout';
	import { notifyActionFailure } from '$lib/utils/failure';
	import { serverNow } from '$lib/utils/serverClock';
	import type { FreeVpnState } from '../freeVpnState.svelte';
	import WarpFiltersEditor from '../WarpFiltersEditor.svelte';
	import WarpRouteField from '../WarpRouteField.svelte';
	import { LIMITS, defaultFilters, formatElapsed, parseGoTime, routeDisplayLabel, sanitizeInt, warpCause } from '../warpscoutUi';
	import WarpObfuscationSection from './WarpObfuscationSection.svelte';

	interface Props {
		st: FreeVpnState;
		/** Нажата «Начать поиск». */
		onstart: () => void;
	}

	let { st, onstart }: Props = $props();

	let stopping = $state(false);
	let now = $state(serverNow());

	const ws = $derived(st.ws);
	const scan = $derived<WarpScanStatus>(ws?.scan ?? { running: false, total: 0, done: 0, hits: [] });
	const running = $derived(scan.running);
	const manualOwner = $derived(!scan.owner || scan.owner === 'manual');
	const found = $derived(scan.hits?.length ?? 0);
	// Поиск могли остановить раньше, чем стало известно число узлов.
	const finished = $derived(!running && (scan.total > 0 || !!scan.aborted || !!scan.error));
	const route = $derived(
		routeDisplayLabel(ws?.routes ?? [], ws?.defaultWan ?? '', (ws?.config.scanInterface ?? '').trim()),
	);

	$effect(() => {
		if (!running) return;
		const t = setInterval(() => (now = serverNow()), 1000);
		return () => clearInterval(t);
	});

	const elapsedMs = $derived.by(() => {
		if (scan.elapsedMs && !running) return scan.elapsedMs;
		const started = parseGoTime(scan.startedAt);
		if (running && started) return Math.max(0, now - started.getTime());
		return scan.elapsedMs ?? 0;
	});
	const progressPct = $derived(
		scan.total > 0 ? Math.min(100, Math.round((scan.done / scan.total) * 100)) : 0,
	);
	// Изменённые условия видны и под закрытым «Дополнительно»: от них зависит, что найдётся.
	const conditions = $derived.by(() => {
		const f = st.scanFilters;
		const out: string[] = [];
		if (st.ws?.config.scanInterface?.trim()) out.push(route);
		if (f.protocol === 'wg') out.push('WireGuard');
		if (f.excludeColos.length > 0 && f.excludeColos.join() !== defaultFilters().excludeColos.join()) out.push(m.warpscout_filters_summary_excl({ list: f.excludeColos.join(', ') }));
		if (f.allowedCountries.length > 0) out.push(m.warpscout_filters_summary_countries({ list: f.allowedCountries.join(', ') }));
		if (f.maxRttMs > 0) out.push(m.warpscout_filters_summary_rtt({ ms: f.maxRttMs }));
		if (f.requireTelegram) out.push(m.warpscout_filters_summary_tg());
		if (f.protocol === 'awg' && f.adaptive) out.push(m.warpscout_filters_summary_adaptive());
		return out.join(' · ');
	});

	// Поле привязано к st.scanMaxHits: здесь введённое уже записано, остаётся
	// зажать его в пределы. Нечисловое у type="number" приходит пустой строкой.
	function onMaxHitsInput(v: string): void {
		const raw = v.trim();
		const n = Math.trunc(Number(raw));
		if (raw === '' || !Number.isFinite(n)) {
			st.scanMaxHits = '';
			return;
		}
		st.scanMaxHits = String(Math.min(LIMITS.maxHits.max, Math.max(LIMITS.maxHits.min, n)));
	}

	function onMaxHitsBlur(): void {
		st.scanMaxHits = String(sanitizeInt(st.scanMaxHits, LIMITS.maxHits));
	}

	async function stopScan(): Promise<void> {
		stopping = true;
		try {
			await api.warpscoutScanStop();
			await st.reload();
		} catch (e) {
			notifyActionFailure(m.freevpn_fail_scan_stop(), warpCause(e));
		} finally {
			stopping = false;
		}
	}
</script>

<p class="kv-desc">{m.freevpn_search_desc()}</p>

{#if running || finished}
	<div class="scan-progress">
		<div
			class="progress-track"
			role="progressbar"
			aria-label={m.warpscout_scan_progress_aria()}
			aria-valuemin={0}
			aria-valuemax={100}
			aria-valuenow={progressPct}
		>
			<div class="progress-bar" style:width={`${progressPct}%`}></div>
		</div>
		<div class="kv-value">
			<span class="kv-muted">
				{m.freevpn_search_progress({ done: scan.done, total: scan.total, found })}
				· {formatElapsed(elapsedMs)}
			</span>
			{#if running && !manualOwner}
				<Badge state="off">{m.warpscout_badge_auto_scan()}</Badge>
			{:else if running}
				<Badge state="off">{m.warpscout_badge_scanning()}</Badge>
			{:else if scan.aborted}
				<Badge state="warn">{m.warpscout_badge_stopped()}</Badge>
			{:else if !scan.error}
				<Badge state="ok">{m.warpscout_badge_done()}</Badge>
			{/if}
		</div>
	</div>
{/if}
{#if scan.error}
	<SaveError error={scan.error} title={m.freevpn_search_failed()} note={m.freevpn_search_failed_note()} />
{:else if !running && scan.total > 0 && !scan.aborted && found === 0}
	<div class="kv-plate nothing">
		<b>{m.warpscout_empty_no_hits_title()}</b>
		<span>{m.warpscout_empty_no_hits_desc({ route })}</span>
	</div>
{/if}

<div class="kv-actions">
	{#if running}
		<Button variant="danger" loading={stopping} onclick={stopScan} disabled={!manualOwner}>
			{#snippet iconBefore()}<Square size={13} />{/snippet}
			{m.common_stop()}
		</Button>
		{#if !manualOwner}<span class="kv-muted">{m.freevpn_search_stop_auto_hint()}</span>{/if}
	{:else}
		<Button
			variant="primary"
			loading={st.startingScan}
			onclick={onstart}
			disabled={!!st.scanBlocked}
			title={st.scanBlocked || undefined}
		>
			{#snippet iconBefore()}<Play size={13} />{/snippet}
			{finished ? m.freevpn_search_again() : m.freevpn_search_start()}
		</Button>
		{#if st.scanBlocked}<span class="kv-muted">{st.scanBlocked}</span>{/if}
	{/if}
</div>

<details class="kv-more">
	<summary>{m.tunnel_edit_advanced()}{#if conditions}<span class="kv-muted">{conditions}</span>{/if}</summary>
	<div class="search-form">
		<WarpRouteField {st} />
		<RadioGroup
			label={m.warpscout_proto_label()}
			name="warp-search-protocol"
			value={st.scanFilters.protocol}
			options={[
				{ value: 'awg', label: 'AmneziaWG' },
				{ value: 'wg', label: 'WireGuard' },
			]}
			disabled={running}
			onchange={(v) => (st.scanFilters.protocol = v)}
		/>
		<div class="count-field">
			<Input
				label={m.freevpn_search_count()}
				help={m.warpscout_limit_title()}
				id="warp-search-count"
				type="number"
				min={String(LIMITS.maxHits.min)}
				max={String(LIMITS.maxHits.max)}
				step="1"
				fullWidth
				bind:value={st.scanMaxHits}
				oninput={onMaxHitsInput}
				onblur={onMaxHitsBlur}
				disabled={running}
			/>
		</div>
		<WarpFiltersEditor bind:filters={st.scanFilters} hideProtocol disabled={running} idPrefix="scan" />
	</div>
	<WarpObfuscationSection {st} />
</details>

<style>
	.search-form {
		display: flex;
		flex-direction: column;
		align-items: flex-start;
		gap: 14px;
		margin-bottom: 24px;
	}
	.count-field {
		width: 100%;
		max-width: 350px;
	}
	.scan-progress {
		display: flex;
		flex-direction: column;
		gap: 6px;
		max-width: 540px;
		margin: 8px 0;
	}
	.nothing {
		margin-top: 8px;
	}
	.progress-track {
		height: 4px;
		border-radius: 2px;
		background: var(--color-bg-tertiary);
		overflow: hidden;
	}
	.progress-bar {
		height: 100%;
		background: var(--color-accent);
		transition: width 0.35s ease;
	}
</style>
