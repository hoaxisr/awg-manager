<script lang="ts">
	import { onDestroy } from 'svelte';
	import { get } from 'svelte/store';
	import { m, uiText, type UiText } from '$lib/i18n';
	import { reasonText } from '$lib/utils/failure';
	import { api } from '$lib/api/client';
	import { fircStatus, refreshFircStatus, watchFircStatus } from '$lib/stores/firc';
	import { Badge, Button, Modal } from '$lib/components/ui';
	import type { FircStatus } from '$lib/types/firc';
	import type { RoutesMigrationReport, RoutesMigrationState } from '$lib/types/routesmigrate';

	interface Props {
		open: boolean;
		data: RoutesMigrationState;
		onclose: () => void;
		/** Перенос или отказ выполнены: состояние на сервере изменилось. */
		onchange?: () => void;
	}

	let { open, data, onclose, onchange }: Props = $props();

	const POLL_MS = 1500;
	const ABORTED = 'aborted';
	const WAIT_MS = 5 * 60 * 1000;

	let result = $state<RoutesMigrationReport | null>(null);
	let phase = $state<'idle' | 'installing' | 'starting' | 'moving'>('idle');
	let error = $state<UiText>('');
	let dead = false;
	onDestroy(() => (dead = true));

	$effect(() => (open ? watchFircStatus() : undefined));

	const st = $derived($fircStatus);
	const report = $derived(result ?? (data.pending ? null : data.report));
	const rules = $derived(report?.rules ?? data.rules);
	const busy = $derived(phase !== 'idle');
	const ownsRouting = $derived(!!st?.selected && !!st.running);

	const phaseText = $derived(
		phase === 'installing'
			? m.routes_migration_phase_installing()
			: phase === 'starting'
				? m.routes_migration_phase_starting()
				: m.routes_migration_phase_moving(),
	);

	/** Ждёт условия по статусу firc; сбой операции пакета и таймаут — исключение. */
	async function waitFirc(cond: (s: FircStatus) => boolean) {
		const deadline = Date.now() + WAIT_MS;
		for (;;) {
			await refreshFircStatus().catch(() => undefined);
			if (dead) throw new Error(ABORTED);
			const s = get(fircStatus);
			if (s) {
				if (cond(s)) return;
				if (s.conflict) throw new Error(m.routes_migration_err_conflict());
				if (s.op.error) throw new Error(m.routes_migration_err_install({ error: s.op.error }));
				if (s.state === 'unsupported') throw new Error(m.routes_migration_err_unsupported());
			}
			if (Date.now() > deadline) throw new Error(m.routes_migration_err_timeout());
			await new Promise((r) => setTimeout(r, POLL_MS));
		}
	}

	async function act(fn: () => Promise<void>) {
		if (busy) return;
		error = '';
		try {
			await fn();
		} catch (e) {
			if (dead) return;
			const reason = reasonText(e);
			error = () => m.routes_migration_err_failed({ error: reason });
			// Исход неизвестен (409 из другой вкладки, обрыв сети): перечитываем состояние.
			onchange?.();
		} finally {
			phase = 'idle';
		}
	}

	async function finish(fn: () => Promise<RoutesMigrationReport>) {
		phase = 'moving';
		const r = await fn();
		if (dead) return;
		result = r;
		onchange?.();
	}

	const decline = () => act(() => finish(() => api.routesMigrationDecline()));

	const move = () =>
		act(async () => {
			if (st?.state === 'absent') {
				phase = 'installing';
				await api.fircPackageOp('install');
				if (dead) return;
				await waitFirc((s) => s.state === 'ready' && !s.op.busy);
			}
			if (!ownsRouting || get(fircStatus)?.state !== 'ready' || !get(fircStatus)?.running) {
				phase = 'starting';
				const next = await api.fircControl('start');
				if (dead) return;
				if (next) fircStatus.set(next);
				await waitFirc((s) => s.selected && s.running);
			}
			await finish(() => api.routesMigrationRun());
		});

	const unsupported = $derived(st?.state === 'unsupported');

	const moveLabel = $derived(
		st?.state === 'absent'
			? m.routes_migration_btn_install()
			: st?.state === 'ready' && !ownsRouting
				? m.routes_migration_btn_start()
				: m.routes_migration_btn_move(),
	);

	const fmtAt = (at: string) => new Date(at).toLocaleString();
</script>

<Modal {open} title={report ? m.routes_migration_report_title() : m.routes_migration_title()} size="lg" {onclose} closeOnBackdrop={!busy}>
	<div class="rm-body">
		{#if report}
			<p class="rm-note">
				{report.outcome === 'moved'
					? m.routes_migration_outcome_moved({ at: fmtAt(report.at) })
					: m.routes_migration_outcome_declined({ at: fmtAt(report.at) })}
			</p>
		{:else if data.fircBlocked}
			<p class="rm-note rm-warn" role="alert">{m.routes_migration_blocked()}</p>
		{:else if unsupported}
			<p class="rm-note rm-warn" role="alert">{m.routes_migration_unsupported()}</p>
		{:else}
			<p class="rm-note">{m.routes_migration_intro()}</p>
		{/if}

		{#if rules.length === 0}
			<p class="rm-note">{m.routes_migration_empty()}</p>
		{:else}
			<ul class="rm-list">
				{#each rules as r, i (i)}
					<li class="rm-rule">
						<div class="rm-head">
							<Badge size="xs" mono variant="muted">{r.kind === 'dns' ? m.routes_migration_kind_dns() : m.routes_migration_kind_static()}</Badge>
							<span class="rm-name">{r.name}</span>
							{#if r.groupName || r.interfaces.length}
								<span class="rm-target">→ {[r.groupName, ...r.interfaces].filter(Boolean).join(' · ')}</span>
							{/if}
							{#if report}
								<Badge size="xs" variant={r.moved ? 'default' : 'warning'}>{r.moved ? m.routes_migration_moved() : m.routes_migration_not_moved()}</Badge>
							{/if}
							{#if r.stricter}
								<Badge size="xs" variant="warning" title={m.routes_migration_stricter_hint()}>{m.routes_migration_stricter()}</Badge>
							{/if}
						</div>
						{#if r.reason}<div class="rm-sub">{r.reason}</div>{/if}
						{#each r.losses ?? [] as loss, j (j)}<div class="rm-sub">{loss}</div>{/each}
						{#if r.stricter}<div class="rm-sub">{m.routes_migration_stricter_hint()}</div>{/if}
					</li>
				{/each}
			</ul>
		{/if}

		{#if busy}<p class="rm-note" role="status">{phaseText}</p>{/if}
		{#if error}<p class="rm-note rm-warn" role="alert">{uiText(error)}</p>{/if}
	</div>

	{#snippet actions()}
		{#if report}
			<Button variant="secondary" onclick={onclose}>{m.routes_migration_btn_close()}</Button>
		{:else if data.fircBlocked}
			<Button variant="primary" onclick={decline} loading={busy}>{m.routes_migration_btn_ok()}</Button>
		{:else}
			<Button variant="secondary" onclick={decline} disabled={busy}>{m.routes_migration_btn_decline()}</Button>
			{#if !unsupported}
				<Button variant="primary" onclick={move} loading={busy} disabled={st === null}>{moveLabel}</Button>
			{/if}
		{/if}
	{/snippet}
</Modal>

<style>
	.rm-body { display: flex; flex-direction: column; gap: 0.75rem; }
	.rm-note { margin: 0; font-size: 0.875rem; color: var(--text-muted); }
	.rm-warn { color: var(--warning, var(--text-primary)); }
	.rm-list { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 0.5rem; }
	.rm-rule { padding: 0.5rem 0.75rem; border: 1px solid var(--border); border-radius: 0.5rem; }
	.rm-head { display: flex; flex-wrap: wrap; align-items: center; gap: 0.5rem; }
	.rm-name { font-weight: 600; }
	.rm-target { color: var(--text-muted); font-size: 0.8125rem; }
	.rm-sub { margin-top: 0.25rem; font-size: 0.8125rem; color: var(--text-muted); }
</style>
