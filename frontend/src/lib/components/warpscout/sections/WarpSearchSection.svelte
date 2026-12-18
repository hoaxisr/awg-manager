<script lang="ts">
	import { Play, Square } from 'lucide-svelte';
	import { api } from '$lib/api/client';
	import { m } from '$lib/i18n';
	import { Badge, Button, FieldHint, RadioGroup } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import type { WarpExportRequest, WarpHit, WarpScanStatus } from '$lib/types/warpscout';
	import WarpCreateDrawer from '../drawers/WarpCreateDrawer.svelte';
	import WarpSwapDrawer from '../drawers/WarpSwapDrawer.svelte';
	import type { FreeVpnState } from '../freeVpnState.svelte';
	import WarpFiltersEditor from '../WarpFiltersEditor.svelte';
	import WarpHitsTable from '../WarpHitsTable.svelte';
	import WarpRouteField from '../WarpRouteField.svelte';
	import {
		LIMITS,
		formatElapsed,
		parseGoTime,
		routeDisplayLabel,
		sanitizeFilters,
		sanitizeInt,
		sortHits,
		warpErrorMessage,
	} from '../warpscoutUi';

	interface Props {
		st: FreeVpnState;
	}

	let { st }: Props = $props();

	let starting = $state(false);
	let stopping = $state(false);
	let exportingEp = $state('');
	let showSettings = $state(false);
	let now = $state(Date.now());
	let createHit = $state<WarpHit | null>(null);
	let swapHit = $state<WarpHit | null>(null);

	const ws = $derived(st.ws);
	const scan = $derived<WarpScanStatus>(ws?.scan ?? { running: false, total: 0, done: 0, hits: [] });
	const running = $derived(scan.running);
	const manualOwner = $derived(!scan.owner || scan.owner === 'manual');
	const hasAccount = $derived(!!ws?.account);
	const scanIface = $derived((ws?.config.scanInterface ?? '').trim());
	const route = $derived(routeDisplayLabel(ws?.routes ?? [], ws?.defaultWan ?? '', scanIface));

	// Причина, по которой поиск сейчас не запустить; пусто — можно.
	const blockedReason = $derived(
		!ws?.engine.available
			? m.warpscout_err_engine_missing()
			: !hasAccount
				? m.warpscout_scan_need_account_hint()
				: ws?.findJunk?.running
					? m.warpscout_err_busy()
					: '',
	);

	$effect(() => {
		if (!running) return;
		const t = setInterval(() => (now = Date.now()), 1000);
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
	const hits = $derived(sortHits(scan.hits));
	// Сводка активных фильтров рядом со ссылкой на настройки.
	const filtersSummary = $derived.by(() => {
		const f = st.scanFilters;
		const out: string[] = [];
		if (f.excludeColos.length > 0) out.push(m.warpscout_filters_summary_excl({ list: f.excludeColos.join(', ') }));
		if (f.allowedCountries.length > 0) out.push(m.warpscout_filters_summary_countries({ list: f.allowedCountries.join(', ') }));
		if (f.maxRttMs > 0) out.push(m.warpscout_filters_summary_rtt({ ms: f.maxRttMs }));
		if (f.requireTelegram) out.push(m.warpscout_filters_summary_tg());
		if (f.protocol === 'awg' && f.adaptive) out.push(m.warpscout_filters_summary_adaptive());
		return out.length > 0 ? out.join(' · ') : m.warpscout_filters_none();
	});
	const showTgCol = $derived(st.scanFilters.requireTelegram || hits.some((h) => h.tgOk));

	function onMaxHitsInput(e: Event): void {
		const el = e.currentTarget as HTMLInputElement;
		const raw = el.value.trim();
		if (raw === '') {
			st.scanMaxHits = '';
			return;
		}
		const n = Math.trunc(Number(raw));
		if (!Number.isFinite(n)) {
			el.value = st.scanMaxHits;
			return;
		}
		st.scanMaxHits = String(Math.min(LIMITS.maxHits.max, Math.max(LIMITS.maxHits.min, n)));
		if (el.value !== st.scanMaxHits) el.value = st.scanMaxHits;
	}

	function onMaxHitsBlur(): void {
		st.scanMaxHits = String(sanitizeInt(st.scanMaxHits, LIMITS.maxHits));
	}

	async function startScan(): Promise<void> {
		const maxHits = sanitizeInt(st.scanMaxHits, LIMITS.maxHits);
		st.scanMaxHits = String(maxHits);
		starting = true;
		try {
			await api.warpscoutScanStart({
				filters: sanitizeFilters(st.scanFilters),
				maxHits,
				maxCandidates: 0,
				ifname: scanIface || undefined,
			});
			await st.reload();
		} catch (e) {
			notifications.error(warpErrorMessage(e));
		} finally {
			starting = false;
		}
	}

	async function stopScan(): Promise<void> {
		stopping = true;
		try {
			await api.warpscoutScanStop();
			await st.reload();
		} catch (e) {
			notifications.error(warpErrorMessage(e));
		} finally {
			stopping = false;
		}
	}

	async function exportConf(h: WarpHit): Promise<void> {
		// Повторное нажатие, пока идёт первый экспорт, игнорируется.
		if (exportingEp) return;
		exportingEp = h.endpoint;
		const protocol = st.scanFilters.protocol;
		try {
			const req: WarpExportRequest = { endpoint: h.endpoint, colo: h.colo || undefined, protocol };
			if (protocol === 'awg' && h.awg) req.awg = h.awg;
			const res = await api.warpscoutExport(req);
			const filename = res.filename || 'warp.conf';
			const url = URL.createObjectURL(new Blob([res.content], { type: 'text/plain;charset=utf-8' }));
			const a = document.createElement('a');
			a.href = url;
			a.download = filename;
			document.body.appendChild(a);
			a.click();
			a.remove();
			URL.revokeObjectURL(url);
			notifications.success(m.warpscout_exported_conf_ok({ filename }));
		} catch (e) {
			notifications.error(warpErrorMessage(e));
		} finally {
			exportingEp = '';
		}
	}
</script>

{#if ws}
	<section class="kv-section">
		<h2 class="kv-title">{m.freevpn_search_title()}</h2>
		<p class="kv-desc">{m.freevpn_search_desc()}</p>

		<div class="search-form">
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
			<WarpRouteField {st} />
			<div class="count-field">
				<span class="field-label-row">
					<label class="field-label" for="warp-search-count">{m.freevpn_search_count()}</label>
					<FieldHint
						text={m.warpscout_limit_title()}
						ariaLabel={m.ui_field_help_aria({ label: m.freevpn_search_count() })}
					/>
				</span>
				<input
					id="warp-search-count"
					class="field-input"
					type="number"
					min={LIMITS.maxHits.min}
					max={LIMITS.maxHits.max}
					step="1"
					value={st.scanMaxHits}
					oninput={onMaxHitsInput}
					onblur={onMaxHitsBlur}
					disabled={running}
				/>
			</div>

			<div>
				<button
					type="button"
					class="kv-link"
					aria-expanded={showSettings}
					onclick={() => (showSettings = !showSettings)}
				>
					{showSettings ? m.freevpn_search_less() : m.freevpn_search_more()}
					<span aria-hidden="true">{showSettings ? '⌃' : '⌄'}</span>
				</button>
				<span class="kv-muted">{filtersSummary}</span>
			</div>
			{#if showSettings}
				<WarpFiltersEditor bind:filters={st.scanFilters} hideProtocol disabled={running} idPrefix="scan" />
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
						loading={starting}
						onclick={startScan}
						disabled={!!blockedReason}
						title={blockedReason || undefined}
					>
						{#snippet iconBefore()}<Play size={13} />{/snippet}
						{m.freevpn_search_start()}
					</Button>
					{#if blockedReason}<span class="kv-muted">{blockedReason}</span>{/if}
				{/if}
			</div>
		</div>

		{#if running || scan.total > 0 || scan.error}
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
						{m.freevpn_search_progress({ done: scan.done, total: scan.total, found: scan.hits?.length ?? 0 })}
						· {formatElapsed(elapsedMs)}
					</span>
					{#if running && !manualOwner}
						<Badge state="off">{m.warpscout_badge_auto_scan()}</Badge>
					{:else if running}
						<Badge state="off">{m.warpscout_badge_scanning()}</Badge>
					{:else if scan.aborted}
						<Badge state="warn">{m.warpscout_badge_stopped()}</Badge>
					{:else if scan.total > 0 && !scan.error}
						<Badge state="ok">{m.warpscout_badge_done()}</Badge>
					{/if}
				</div>
				{#if scan.error}<p class="field-callout-warn">{scan.error}</p>{/if}
			</div>
		{/if}

		{#if !hasAccount}
			<div class="kv-plate">
				<b>{m.warpscout_empty_need_acct_title()}</b>
				<span>{m.warpscout_empty_need_acct_desc()}</span>
			</div>
		{:else if hits.length > 0}
			<WarpHitsTable
				{hits}
				{showTgCol}
				oncreate={(h) => (createHit = h)}
				onswap={(h) => (swapHit = h)}
				onexport={exportConf}
			/>
		{:else if !running && scan.total > 0 && !scan.error}
			<div class="kv-plate">
				<b>{m.warpscout_empty_no_hits_title()}</b>
				<span>{m.warpscout_empty_no_hits_desc({ route })}</span>
			</div>
		{:else if !running}
			<div class="kv-plate">
				<b>{m.warpscout_empty_ready_title()}</b>
				<span>
					{st.scanFilters.protocol === 'awg'
						? m.warpscout_empty_ready_awg({ route })
						: m.warpscout_empty_ready_wg({ route })}
				</span>
			</div>
		{/if}
	</section>

	{#if createHit}
		<WarpCreateDrawer {st} hit={createHit} onclose={() => (createHit = null)} />
	{:else if swapHit}
		<WarpSwapDrawer {st} hit={swapHit} onclose={() => (swapHit = null)} />
	{/if}
{/if}

<style>
	.search-form {
		display: flex;
		flex-direction: column;
		align-items: flex-start;
		gap: 14px;
	}
	.count-field {
		display: flex;
		flex-direction: column;
		gap: 4px;
		width: 100%;
		max-width: 350px;
	}
	.scan-progress {
		display: flex;
		flex-direction: column;
		gap: 6px;
		max-width: 540px;
		margin: 16px 0 4px;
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
