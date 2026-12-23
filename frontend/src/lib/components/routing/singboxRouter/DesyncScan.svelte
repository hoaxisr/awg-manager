<script lang="ts">
	import { m } from '$lib/i18n';
	import { failureText } from '$lib/utils/failure';
	import { Button, Dropdown, type DropdownOption } from '$lib/components/ui';
	import { api } from '$lib/api/client';
	import { onResourceInvalidated } from '$lib/stores/storeRegistry';
	import { desyncScanRows } from './desyncDraft';
	import type { SingboxDesyncScanSet, SingboxDesyncScanState, SingboxRouterOutbound } from '$lib/types';

	interface Props {
		/** Outbound из текущей формы; бросает на неверном вводе. */
		build: () => SingboxRouterOutbound;
		target: string;
		protocol: 'tls' | 'http';
		onApply: (fields: { preset: string; mode?: string }) => void;
	}
	let { build, target, protocol, onApply }: Props = $props();

	let set = $state<SingboxDesyncScanSet>('base');
	let scan = $state<SingboxDesyncScanState | null>(null);
	// Профили — цепочки по TLS ClientHello: обычный HTTP они не меняют.
	const goldenAllowed = $derived(protocol === 'tls' || target.toLowerCase().startsWith('https://'));
	const setOptions = $derived<DropdownOption<SingboxDesyncScanSet>[]>([
		{ value: 'base', label: m.routing_desync_scan_set_base() },
		...(goldenAllowed || scan?.running ? [{ value: 'golden' as const, label: m.routing_desync_scan_set_golden() }] : []),
	]);
	$effect(() => {
		if (!goldenAllowed && !scan?.running) set = 'base';
	});

	let busy = $state(false);
	let error = $state('');

	// Ответы приходят не по порядку: применяется только последний запрошенный.
	let requested = 0;
	async function request(call: () => Promise<SingboxDesyncScanState>): Promise<void> {
		const mine = ++requested;
		try {
			const next = await call();
			if (mine !== requested) return;
			scan = next;
			// Идущая задача (окно открыли заново) показывает свой набор.
			if (next.running) set = next.set as SingboxDesyncScanSet;
		} catch (e) {
			error = failureText(m.failure_not_done(), e);
		}
	}
	const load = () => request(() => api.singboxRouterDesyncScanState());
	// Подписка зовётся и после восстановления связи (invalidateAll): шина может терять события.
	$effect(() => {
		void load();
		return onResourceInvalidated('singbox.router.desyncScan', () => void load());
	});

	async function act(call: () => Promise<SingboxDesyncScanState>): Promise<void> {
		busy = true;
		error = '';
		await request(call);
		busy = false;
		if (error) void load();
	}
	const start = () => act(async () => api.singboxRouterDesyncScanStart(build(), target, protocol, set));
	const stop = () => act(() => api.singboxRouterDesyncScanStop());

	function formInterface(): string {
		try {
			return build().bind_interface ?? '';
		} catch {
			return '';
		}
	}
	const sameInterface = $derived(!scan || scan.bind_interface === formInterface());
	const rows = $derived(scan ? desyncScanRows({ ...scan, rows: scan.rows ?? [] }) : []);
	const outcome = $derived.by(() => {
		switch (scan?.outcome) {
			case 'direct_ok': return m.routing_desync_scan_direct_ok();
			case 'found': return m.routing_desync_scan_found();
			case 'exhausted': return m.routing_desync_scan_exhausted();
			case 'stopped': return m.routing_desync_scan_stopped();
			case 'error': return m.routing_desync_scan_failed({ error: scan.error ?? '' });
			default: return '';
		}
	});
</script>

<div class="form-section form-section-divided">
	<div class="section-label">{m.routing_desync_scan_title()}</div>
	<div class="field">
		<div class="lbl">{m.routing_desync_scan_set()}</div>
		<Dropdown bind:value={set} options={setOptions} disabled={scan?.running} fullWidth />
	</div>
	<div class="actions">
		<Button variant="secondary" size="sm" type="button" onclick={start} disabled={busy || scan?.running || !target} loading={busy}>
			{m.routing_desync_scan_run()}
		</Button>
		{#if scan?.running}
			<Button variant="ghost" size="sm" type="button" onclick={stop} disabled={busy}>
				{m.routing_desync_scan_stop()}
			</Button>
		{/if}
	</div>
	{#if error}<div class="error">{error}</div>{/if}
	{#if scan && scan.target}
		<div class="summary">
			<span>{m.routing_desync_scan_for({ target: scan.target })}</span>
			<span>{m.routing_desync_scan_progress({ done: scan.done, total: scan.total, found: scan.found })}</span>
		</div>
		{#if scan.running}<progress value={scan.done} max={scan.total}></progress>{/if}
		{#if outcome}<div class="type-hint">{outcome}</div>{/if}
		{#if rows.length}
			<table>
				<thead>
					<tr><th>{m.routing_desync_scan_mode()}</th><th>{m.routing_desync_scan_result()}</th><th></th></tr>
				</thead>
				<tbody>
					{#each rows as row (row.label)}
						{@const works = row.successes === 3}
						<tr>
							<td class="mono">{row.label}</td>
							<td class:ok={works} class:fail={!works}>
								{row.successes}/{row.attempts} ·
								{works ? `${row.result.latency_ms.toFixed(0)} ${m.routing_desync_ms()}` : row.result.error}
							</td>
							<td class="apply">
								{#if works}
									<Button variant="ghost" size="sm" type="button" disabled={!sameInterface} onclick={() => onApply({ preset: row.preset, mode: row.mode })}>
										{m.routing_desync_scan_apply()}
									</Button>
								{/if}
							</td>
						</tr>
					{/each}
				</tbody>
			</table>
		{/if}
		{#if !sameInterface}
			<div class="type-hint">{m.routing_desync_scan_other_iface({ iface: scan.bind_interface || '—' })}</div>
		{/if}
	{/if}
	<div class="type-hint">{m.routing_desync_scan_hint()}</div>
</div>

<style>
	.actions {
		display: flex;
		gap: 0.5rem;
		flex-wrap: wrap;
	}

	.summary {
		display: flex;
		justify-content: space-between;
		flex-wrap: wrap;
		gap: 0.25rem 0.75rem;
		font-size: 0.85rem;
		overflow-wrap: anywhere;
	}

	progress {
		width: 100%;
		accent-color: var(--color-success);
	}

	table {
		width: 100%;
		border-collapse: collapse;
		font-size: 0.78rem;
		table-layout: fixed;
	}

	th,
	td {
		text-align: left;
		padding: 0.3rem 0.4rem;
		border-bottom: 1px solid var(--border);
		overflow-wrap: anywhere;
	}

	th {
		color: var(--text-muted, var(--muted-text));
		font-weight: 500;
	}

	.mono {
		font-family: var(--font-mono, monospace);
	}

	.ok {
		color: var(--color-success);
	}

	.fail {
		color: var(--color-error);
	}

	.apply {
		width: 7rem;
		text-align: right;
	}
</style>
