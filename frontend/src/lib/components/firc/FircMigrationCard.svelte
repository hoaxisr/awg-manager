<script lang="ts">
	import { m } from '$lib/i18n';
	import { Badge, Button, Card, ConfirmModal } from '$lib/components/ui';
	import { formatTime } from '$lib/utils/format';
	import type { FircDropped, FircMigrationAction, FircMigrationPhase, FircMigrationStatus } from '$lib/types/firc';

	interface Props {
		migration: FircMigrationStatus;
		/** Действие вкладки в ходу: кнопки заблокированы. */
		busy?: boolean;
		/** name — штамп копии для delete-copy. */
		onaction: (action: FircMigrationAction, name?: string) => void | Promise<void>;
	}

	let { migration, busy = false, onaction }: Props = $props();

	/** Штамп копии, удаление которой подтверждается. */
	let confirmDelete = $state<string | null>(null);

	const STEP: Record<FircMigrationPhase, () => string> = {
		plan: m.firc_mig_step_plan,
		fetch: m.firc_mig_step_fetch,
		copy: m.firc_mig_step_copy,
		cutover: m.firc_mig_step_cutover,
		install: m.firc_mig_step_install,
		verify: m.firc_mig_step_verify,
		done: m.firc_mig_step_done,
	};

	const done = $derived(migration.phase === 'done');
	const step = $derived(STEP[migration.phase]());
	// Точка невозврата пройдена: прежнего рантайма уже нет.
	const afterCutover = $derived(['cutover', 'install', 'verify'].includes(migration.phase));
	const locked = $derived(busy || migration.running);

	// Legacy по одним файлам: переезд только по кнопке (п. 6.1, вариант A).
	const awaiting = $derived(!!migration.awaitingStart && !migration.running);

	const headline = $derived.by(() => {
		if (awaiting) return m.firc_mig_await_start();
		if (migration.running) return m.firc_mig_running({ step });
		if (!migration.error) return m.firc_mig_pending();
		if (afterCutover) return m.firc_mig_failed_step({ step });
		if (migration.phase === 'fetch') return m.firc_mig_waiting_repo();
		return m.firc_mig_waiting({ step });
	});

	const r = $derived(migration.report);
	const names = (list: string[] | null | undefined) => (list ?? []).join(', ');

	// id серверов из awgm-ext.json прежнего рантайма; незнакомый — как есть.
	const SERVER: Record<string, () => string> = {
		awg_server: m.firc_mig_srv_awg,
		wdtt_server: m.firc_mig_srv_wdtt,
		freeturn_server: m.firc_mig_srv_freeturn,
		vless_xhttp_server: m.firc_mig_srv_vless,
		keenetic_wg: m.firc_mig_srv_keenetic,
	};
	function serverLabel(id: string): string {
		if (SERVER[id]) return SERVER[id]();
		if (id.startsWith('managed:')) return m.firc_mig_srv_managed({ name: id.slice(8) });
		if (id.startsWith('wg:')) return m.firc_mig_srv_wg({ name: id.slice(3) });
		return id;
	}
	const has = (list: unknown[] | null | undefined) => (list?.length ?? 0) > 0;

	function sourceLine(d: FircDropped): string {
		if (d.why === 'disabled') return m.firc_mig_dropped_source_disabled({ name: d.name });
		if (d.why === 'unknown') return m.firc_mig_dropped_source_unknown({ name: d.name });
		return m.firc_mig_dropped_source_proto({ name: d.name, proto: d.why });
	}

	function listLine(d: FircDropped): string {
		return d.why === 'lists' ? m.firc_mig_dropped_list_dup({ name: d.name }) : m.firc_mig_dropped_list_nourl({ name: d.name });
	}

	const lost = $derived.by((): string[] => {
		if (!r) return [];
		const out: string[] = [];
		if (r.lostGlobal) out.push(m.firc_mig_lost_global());
		// Группа Global и прежний globalTarget — одна потеря: строка одна.
		for (const d of r.droppedGroups ?? []) {
			if (!(r.lostGlobal && d.why === 'global')) out.push(m.firc_mig_dropped_group({ name: d.name }));
		}
		if (has(r.lostProxyGroups)) out.push(m.firc_mig_lost_proxy_groups({ names: names(r.lostProxyGroups) }));
		if (has(r.lostGroupChecks)) out.push(m.firc_mig_lost_checks({ names: names(r.lostGroupChecks) }));
		if (has(r.lostFilterExclude)) out.push(m.firc_mig_lost_filter_exclude({ names: names(r.lostFilterExclude) }));
		if (has(r.lostFilters)) out.push(m.firc_mig_lost_filters({ names: names(r.lostFilters) }));
		if (r.lostRouterTraffic) out.push(m.firc_mig_lost_router_traffic());
		if (r.vlessServerToDirect) out.push(m.firc_mig_vless_direct());
		for (const d of r.droppedTunnels ?? []) out.push(m.firc_mig_dropped_tunnel({ name: d.name }));
		for (const d of r.droppedSources ?? []) out.push(sourceLine(d));
		for (const d of r.groupsUsingDroppedTunnels ?? []) out.push(m.firc_mig_group_uses_dropped({ name: d.name, device: d.why }));
		for (const d of r.droppedUplinks ?? []) out.push(m.firc_mig_dropped_uplink({ name: d.name, id: d.why }));
		for (const d of r.droppedLists ?? []) out.push(listLine(d));
		if (has(r.serversNotFound)) out.push(m.firc_mig_servers_not_found({ names: (r.serversNotFound ?? []).map(serverLabel).join(', ') }));
		return out;
	});

	// Копию незаконченного переезда бэкенд не удалит: кнопки у неё нет.
	const deletable = (name: string) => done || name !== migration.stamp;
	const copyPath = (name: string) => `${migration.copiesDir}/${name}`;

	const copyLine = $derived.by(() => {
		if (migration.copyDeleted) return m.firc_mig_copy_deleted();
		// Копия журнала уже есть в списке копий — второй раз путь не нужен.
		if (migration.stamp && migration.copies?.includes(migration.stamp)) return '';
		if (migration.copyPath) return m.firc_mig_copy_at({ path: migration.copyPath });
		return m.firc_mig_copy_will({ path: migration.copiesDir });
	});
</script>

<Card>
	{#snippet header()}
		<div class="mig-head">
			<span class="mig-title">{done ? m.firc_mig_done_title() : m.firc_mig_title()}</span>
			{#if !done && !awaiting}<Badge variant={migration.error ? 'warning' : 'info'} size="xs">{step}</Badge>{/if}
		</div>
	{/snippet}

	<div class="mig-body">
		{#if !done}
			<p class="mig-headline">{headline}</p>
			{#if migration.error && !migration.running}
				<p class="mig-error">{m.firc_mig_reason({ error: migration.error })}</p>
				{#if afterCutover}<p class="mig-muted">{m.firc_mig_failed_note()}</p>{/if}
				{#if awaiting}
					<p class="mig-muted">{m.firc_mig_needs_start()}</p>
				{:else if migration.nextAttempt}
					<p class="mig-muted">{m.firc_mig_next_attempt({ time: formatTime(migration.nextAttempt) })}</p>
				{:else}
					<p class="mig-muted">{m.firc_mig_needs_retry()}</p>
				{/if}
			{/if}
		{/if}

		{#if r}
			<section class="mig-section">
				<h4 class="mig-section-title">{done ? m.firc_mig_moved_title() : m.firc_mig_moves_title()}</h4>
				<ul class="mig-list">
					<li>{m.firc_mig_moves_all()}</li>
					{#if r.listsConverted > 0}<li>{m.firc_mig_lists_converted({ count: r.listsConverted })}</li>{/if}
					{#if has(r.linkAdded)}<li>{m.firc_mig_link_added({ names: names(r.linkAdded) })}</li>{/if}
				</ul>
			</section>
			<section class="mig-section">
				<h4 class="mig-section-title">{done ? m.firc_mig_lost_done_title() : m.firc_mig_lost_title()}</h4>
				{#if lost.length === 0}
					<p class="mig-muted">{m.firc_mig_lost_nothing()}</p>
				{:else}
					<ul class="mig-list">
						{#each lost as line, i (i)}<li>{line}</li>{/each}
					</ul>
				{/if}
			</section>
		{/if}

		{#if copyLine}<p class="mig-muted mig-copy">{copyLine}</p>{/if}
		{#if migration.copies?.length}
			<ul class="mig-list">
				{#each migration.copies as name (name)}
					<li class="mig-copy-row">
						<span class="mig-copy">{copyPath(name)}</span>
						{#if deletable(name)}
							<Button size="sm" variant="outline-danger" disabled={locked} onclick={() => (confirmDelete = name)}>
								{m.firc_mig_delete_copy()}
							</Button>
						{/if}
					</li>
				{/each}
			</ul>
		{/if}
	</div>

	{#snippet footer()}
		<div class="mig-actions">
			{#if done}
				<Button size="sm" variant="primary" disabled={locked} onclick={() => onaction('dismiss')}>{m.firc_mig_dismiss()}</Button>
			{:else if awaiting}
				<Button size="sm" variant="primary" disabled={locked} onclick={() => onaction('start')}>{m.firc_mig_start()}</Button>
			{:else}
				<Button size="sm" variant="secondary" disabled={locked} onclick={() => onaction('retry')}>{m.firc_mig_retry()}</Button>
			{/if}
		</div>
	{/snippet}
</Card>

{#if confirmDelete}
	<ConfirmModal
		open
		title={m.firc_mig_delete_copy()}
		message={m.firc_mig_delete_copy_confirm()}
		secondary={m.firc_mig_delete_copy_secondary()}
		filePath={copyPath(confirmDelete)}
		confirmLabel={m.firc_mig_delete_copy()}
		cancelLabel={m.common_cancel()}
		variant="danger"
		onConfirm={() => {
			const name = confirmDelete ?? undefined;
			confirmDelete = null;
			return onaction('delete-copy', name);
		}}
		onClose={() => (confirmDelete = null)}
	/>
{/if}

<style>
	.mig-head {
		display: flex;
		align-items: center;
		gap: 0.5rem;
		flex-wrap: wrap;
	}

	.mig-title {
		font-weight: 600;
		color: var(--text-primary);
	}

	.mig-body {
		display: flex;
		flex-direction: column;
		gap: 0.5rem;
		font-size: var(--fs-sm, 0.8125rem);
		min-width: 0;
	}

	.mig-body p {
		margin: 0;
		overflow-wrap: anywhere;
	}

	.mig-headline {
		color: var(--text-primary);
		font-weight: 500;
	}

	.mig-error {
		color: var(--danger, #f7768e);
	}

	.mig-muted {
		color: var(--text-muted);
	}

	.mig-copy {
		font-family: var(--font-mono);
		font-size: 0.75rem;
	}

	.mig-copy-row {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 0.5rem;
		flex-wrap: wrap;
		min-width: 0;
	}

	.mig-copy-row .mig-copy {
		overflow-wrap: anywhere;
	}

	.mig-section-title {
		margin: 0.25rem 0;
		font-size: 0.75rem;
		font-weight: 600;
		text-transform: uppercase;
		letter-spacing: 0.04em;
		color: var(--text-secondary);
	}

	.mig-list {
		margin: 0;
		padding-left: 1.1rem;
		display: flex;
		flex-direction: column;
		gap: 0.2rem;
		color: var(--text-primary);
		overflow-wrap: anywhere;
	}

	.mig-actions {
		display: flex;
		flex-wrap: wrap;
		justify-content: flex-end;
		gap: 0.5rem;
	}
</style>
