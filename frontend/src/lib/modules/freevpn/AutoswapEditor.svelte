<!-- «Смена сервера»: менять ли его самому, при какой задержке и как часто проверять. -->
<script lang="ts">
	import { untrack } from 'svelte';
	import { m } from '$lib/i18n';
	import { Button, Dropdown, FormToggle } from '$lib/components/ui';
	import DraftDrawer from './DraftDrawer.svelte';
	import type { AutoswapRow, CheckPatch, TunnelCheck } from './api';
	import { formatEvery } from '$lib/utils/format';
	import { cityName } from './places';
	import type { Vpn } from './rows';
	import StateNotice from './StateNotice.svelte';

	interface Props {
		vpn: Vpn;
		auto: AutoswapRow;
		check: TunnelCheck;
		locale: string;
		saving: boolean;
		/** Только то, что изменили. */
		onsave: (change: { enabled?: boolean; check?: CheckPatch }) => void;
		onclose: () => void;
	}

	let { vpn, auto, check, locale, saving, onsave, onclose }: Props = $props();

	const INTERVALS = [30, 45, 60, 120, 300];
	const THRESHOLDS = [2, 3, 4, 5];
	const LATENCIES = [100, 150, 200, 300];

	// Правится копия, снятая при открытии: события во время правки ввод не затирают.
	const initial = untrack(() => ({ ...check.settings, enabled: auto.enabled, checked: check.settings.enabled }));
	let enabled = $state(initial.enabled);
	let interval = $state(String(initial.intervalSec));
	let threshold = $state(String(initial.failThreshold));
	/** Пусто — по задержке не менять. */
	let latency = $state(String(initial.maxLatencyMs ?? ''));

	/** Значения из записи может не быть среди готовых. */
	const options = (values: number[], own: number | undefined, label: (n: number) => string) =>
		[...new Set([...values, own ?? values[0]])].sort((a, b) => a - b).map((n) => ({ value: String(n), label: label(n) }));

	const maxLatency = $derived(Number(latency) || undefined);
	const edited = $derived(
		enabled !== initial.enabled ||
			Number(interval) !== initial.intervalSec ||
			Number(threshold) !== initial.failThreshold ||
			maxLatency !== initial.maxLatencyMs,
	);
	const patch = $derived<CheckPatch>({
		// Без проверки обрыв некому заметить: менять сервер — значит и проверять его.
		...(enabled && !initial.checked && { enabled: true }),
		...(Number(interval) !== initial.intervalSec && { intervalSec: Number(interval) }),
		...(Number(threshold) !== initial.failThreshold && { failThreshold: Number(threshold) }),
		...(maxLatency !== initial.maxLatencyMs && { maxLatencyMs: maxLatency ?? null }),
	});
	const change = $derived({
		...(enabled !== initial.enabled && { enabled }),
		...(Object.keys(patch).length > 0 && { check: patch }),
	});
	const skipped = $derived(check.settings.excludeColos.map((c) => cityName(c, locale) || c).join(', '));

	const nowMs = $derived(check.last?.latencyMs);

	function save(): void {
		if (Object.keys(change).length === 0) onclose();
		else onsave(change);
	}
</script>

<DraftDrawer open title={m.m_freevpn_if_down()} dirty={edited} {saving} onsave={save} {onclose}>
	<p>{m.m_freevpn_if_down_desc({ vpn })} {vpn === 'WARP' ? m.m_freevpn_if_down_new_key() : m.m_freevpn_proton_if_down_limit()}</p>
	<FormToggle size="sm" label={m.m_freevpn_if_down_toggle()} bind:checked={enabled} disabled={saving} />
	{#if !initial.checked}
		<StateNotice tone="warn" text={enabled ? m.m_freevpn_if_down_check_on() : ''}>{m.m_freevpn_if_down_check_off()}</StateNotice>
	{/if}
	<div>
		<h3 class="editor-group-title">{m.m_freevpn_if_down_when()}</h3>
		<ul>
			<li>{m.m_freevpn_if_down_silent()}</li>
			{#if skipped}<li>{m.m_freevpn_if_down_moved({ cities: skipped })}</li>{/if}
			{#if vpn === 'WARP'}<li>{m.m_freevpn_if_down_bypass()}</li>{/if}
			{#if maxLatency}<li>{m.m_freevpn_slow_when({ ms: maxLatency })}</li>{/if}
		</ul>
	</div>
	<!-- Выбор сервера ProtonVPN — за человеком: по задержке его не меняют. -->
	{#if vpn === 'WARP'}
		<Dropdown
			label={m.m_freevpn_slow_limit()}
			hint={nowMs === undefined ? undefined : m.m_freevpn_slow_now({ ms: nowMs })}
			bind:value={latency}
			options={[
				{ value: '', label: m.m_freevpn_slow_never() },
				...options(LATENCIES, initial.maxLatencyMs, (ms) => m.m_freevpn_slow_over({ ms })),
			]}
			disabled={saving}
			fullWidth
		/>
	{/if}
	<h3 class="editor-group-title">{m.m_freevpn_if_down_check()}</h3>
	<Dropdown
		label={m.m_freevpn_if_down_interval()}
		bind:value={interval}
		options={options(INTERVALS, initial.intervalSec, formatEvery)}
		disabled={saving}
		fullWidth
	/>
	<Dropdown
		label={m.m_freevpn_if_down_threshold()}
		bind:value={threshold}
		options={options(THRESHOLDS, initial.failThreshold, (count) => m.m_freevpn_after_fails({ count }))}
		disabled={saving}
		fullWidth
	/>
</DraftDrawer>

<style>
	ul {
		margin: 8px 0 0;
		padding-left: 20px;
		list-style: disc;
	}
	li {
		padding: 2px 0;
	}
</style>
