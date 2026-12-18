<script lang="ts">
	import { m } from '$lib/i18n';
	import { Badge, Button, ConfirmModal, RadioGroup, RowMenu, RowMenuItem, Toggle } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import type { WarpConfig, WarpProfileMode } from '$lib/types/warpscout';
	import WarpProfileDrawer from '../drawers/WarpProfileDrawer.svelte';
	import type { FreeVpnState } from '../freeVpnState.svelte';
	import {
		buildSparkBars,
		countryFlag,
		formatSlaPct,
		formatUptime,
		humanizeSwapReason,
		latencyTone,
		parseGoTime,
		sanitizeConfig,
		setProfileEnabled,
		setProfileMode,
		watchStateView,
	} from '../warpscoutUi';

	interface Props {
		st: FreeVpnState;
	}

	let { st }: Props = $props();

	// undefined — окно закрыто, null — новый профиль.
	let editing = $state<string | null | undefined>(undefined);
	let deleteId = $state<string | null>(null);
	let deleting = $state(false);
	let modeEl = $state<HTMLDivElement | null>(null);

	const config = $derived(st.ws?.config ?? null);
	const profiles = $derived(config?.profiles ?? []);
	const watchById = $derived(new Map((st.ws?.watch ?? []).map((w) => [w.profileId, w])));
	const statsById = $derived(new Map((st.ws?.stats ?? []).map((s) => [s.profileId, s])));
	const deleteName = $derived(profiles.find((p) => p.id === deleteId)?.name ?? '');

	const modeOptions = $derived<{ value: WarpProfileMode; label: string }[]>([
		{ value: 'single', label: m.freevpn_mode_single() },
		{ value: 'multi', label: m.freevpn_mode_multi() },
	]);

	// Тон watchStateView → плашка состояния роутера.
	const PLATE: Record<string, 'ok' | 'warn' | 'err'> = { ok: 'ok', warn: 'warn', err: 'err' };

	/**
	 * Действия таблицы сохраняются сразу: сохранённая конфигурация плюс одно
	 * изменение. Черновиков вне окна профиля нет.
	 */
	async function saveWith(mutate: (c: WarpConfig) => void): Promise<boolean> {
		if (!st.ws) return false;
		const c = $state.snapshot(st.ws.config);
		mutate(c);
		const next = sanitizeConfig(c);
		const ok = await st.saveConfig({
			profiles: next.profiles,
			profileMode: next.profileMode,
			activeProfileId: next.activeProfileId,
			autoRename: next.autoRename,
		});
		if (ok) notifications.success(m.warpscout_autopilot_saved());
		return ok;
	}

	async function changeMode(mode: WarpProfileMode): Promise<void> {
		if (await saveWith((c) => setProfileMode(c, mode))) return;
		// Не сохранилось: браузер уже отметил выбранную радиокнопку — вернуть сохранённую.
		for (const r of modeEl?.querySelectorAll<HTMLInputElement>('input[type="radio"]') ?? []) {
			r.checked = r.value === config?.profileMode;
		}
	}

	async function changeAutoRename(e: Event): Promise<void> {
		const box = e.currentTarget as HTMLInputElement;
		const on = box.checked;
		if (!(await saveWith((c) => (c.autoRename = on)))) box.checked = !on;
	}

	async function confirmDelete(): Promise<void> {
		const id = deleteId;
		if (!id) return;
		deleting = true;
		try {
			await saveWith((c) => {
				c.profiles = c.profiles.filter((p) => p.id !== id);
				if (c.activeProfileId === id) c.activeProfileId = undefined;
			});
		} finally {
			deleting = false;
			deleteId = null;
		}
	}
</script>

{#if config}
	<section class="kv-section">
		<h2 class="kv-title">{m.freevpn_profiles_title()}</h2>
		<p class="kv-desc">{m.freevpn_profiles_desc()}</p>

		<div bind:this={modeEl}>
			<RadioGroup
				label={m.freevpn_mode_label()}
				name="warp-profile-mode"
				value={config.profileMode}
				options={modeOptions}
				disabled={st.saving}
				onchange={changeMode}
			/>
		</div>
		<label class="check-row" title={m.warpscout_autorename_tip()}>
			<input
				type="checkbox"
				checked={config.autoRename !== false}
				disabled={st.saving}
				onchange={changeAutoRename}
			/>
			{m.warpscout_autorename_toggle()}
		</label>

		<div class="kv-actions">
			<Button onclick={() => (editing = null)}>{m.freevpn_add_profile()}</Button>
		</div>

		{#if profiles.length === 0}
			<div class="kv-plate">{m.warpscout_empty_profiles()}</div>
		{:else}
			<table class="profiles" aria-label={m.freevpn_profiles_title()}>
				<thead>
					<tr>
						<th class="col-toggle"></th>
						<th>{m.freevpn_col_profile()}</th>
						<th>{m.freevpn_col_tunnel()}</th>
						<th class="col-node">{m.freevpn_col_node()}</th>
						<th>{m.freevpn_col_ping()}</th>
						<th class="col-checks">{m.freevpn_col_checks()}</th>
						<th>{m.freevpn_col_state()}</th>
						<th class="col-menu"></th>
					</tr>
				</thead>
				<tbody>
					{#each profiles as p (p.id)}
						{@const watch = watchById.get(p.id)}
						{@const stats = statsById.get(p.id)}
						{@const tgt = st.targets.find((t) => t.mode === p.targetMode && t.id === p.targetId)}
						{@const trace = p.enabled ? watch?.trace : undefined}
						{@const view = watchStateView(watch?.state)}
						{@const ep = watch?.endpoint || tgt?.endpoint || stats?.currentEndpoint || ''}
						<tr>
							<td class="col-toggle">
								<Toggle
									size="sm"
									checked={p.enabled}
									controlled
									disabled={st.saving}
									ariaLabel={p.name}
									onchange={(on) => void saveWith((c) => setProfileEnabled(c, p.id, on))}
								/>
							</td>
							<td class="col-name">
								<button type="button" class="name-link" onclick={() => (editing = p.id)}>
									{p.name || m.warpscout_unnamed()}
								</button>
							</td>
							<td class="col-tunnel">
								{#if tgt}
									{tgt.name}
									{#if tgt.iface && tgt.iface !== tgt.name}<span class="sub">{tgt.iface}</span>{/if}
								{:else if p.targetId}
									<span class="warn">{m.warpscout_target_missing_pill({ id: p.targetId })}</span>
								{:else}
									<span class="warn">{m.warpscout_pick_tunnel_pill()}</span>
								{/if}
							</td>
							<td class="col-node">
								<span class="mono">{ep || '—'}</span>
								{#if trace?.colo || parseGoTime(stats?.endpointSince)}
									<span class="sub line">
										{#if trace?.colo}
											{trace.loc ? countryFlag(trace.loc) : ''} {trace.colo}
										{/if}
										{#if parseGoTime(stats?.endpointSince)}
											{trace?.colo ? '·' : ''}
											{m.freevpn_node_since({ time: formatUptime(stats?.endpointSince) })}
										{/if}
									</span>
								{/if}
							</td>
							<td class="col-ping lat-{latencyTone(trace?.latencyMs)}">
								{trace && trace.latencyMs > 0 ? m.warpscout_ms({ ms: trace.latencyMs }) : '—'}
							</td>
							<td class="col-checks">
								{#if stats && stats.checksTotal > 0}
									<span class="strip" aria-hidden="true">
										{#each buildSparkBars(stats.samples) as s, i (i)}
											<i class:fail={s && !s.ok} class:empty={!s}></i>
										{/each}
									</span>
									<span class="sub line">
										{m.freevpn_checks_ratio({
											pct: formatSlaPct(stats.checksOk, stats.checksTotal),
											ok: stats.checksOk,
											total: stats.checksTotal,
										})}
									</span>
								{:else}
									<span class="sub">{m.warpscout_state_no_data()}</span>
								{/if}
							</td>
							<td class="col-state">
								{#if p.enabled}
									<Badge
										state={PLATE[view.tone] ?? 'off'}
										uppercase
										title={watch?.message ? humanizeSwapReason(watch.message) : undefined}
									>
										{view.label}
									</Badge>
								{:else}
									<Badge state="off" uppercase>{m.warpscout_badge_off()}</Badge>
								{/if}
							</td>
							<td class="col-menu">
								<RowMenu ariaLabel={m.warpscout_row_more_aria()}>
									{#snippet menu(close)}
										<RowMenuItem {close} onclick={() => (editing = p.id)}>{m.warpscout_configure()}</RowMenuItem>
										<RowMenuItem {close} danger disabled={st.saving} onclick={() => (deleteId = p.id)}>
											{m.common_delete()}
										</RowMenuItem>
									{/snippet}
								</RowMenu>
							</td>
						</tr>
					{/each}
				</tbody>
			</table>
		{/if}
	</section>

	{#if editing !== undefined}
		<WarpProfileDrawer {st} profileId={editing} onclose={() => (editing = undefined)} />
	{/if}

	<ConfirmModal
		open={deleteId !== null}
		title={m.warpscout_confirm_del_profile_title()}
		message={m.warpscout_confirm_del_profile_msg({ name: deleteName })}
		confirmLabel={m.common_delete()}
		variant="danger"
		busy={deleting}
		onConfirm={confirmDelete}
		onClose={() => (deleteId = null)}
	/>
{/if}

<style>
	.check-row {
		display: flex;
		align-items: center;
		gap: 8px;
		min-height: 34px;
		font-size: 14px;
		color: var(--color-text-primary);
		cursor: pointer;
	}
	.check-row input {
		width: 16px;
		height: 16px;
		margin: 0;
		accent-color: var(--color-accent);
	}
	/* Вид таблицы — как у «Туннелей» (TunnelTable). */
	.profiles {
		width: 100%;
		margin-top: 12px;
		border-collapse: collapse;
		font-size: 14px;
		color: var(--color-text-primary);
	}
	th {
		padding: 8px 12px;
		text-align: left;
		font-size: 12px;
		font-weight: 500;
		color: var(--color-text-muted);
		background: var(--color-bg-tertiary);
		white-space: nowrap;
	}
	td {
		padding: 10px 12px;
		border-bottom: 1px solid var(--color-border);
		vertical-align: middle;
	}
	.col-toggle,
	.col-menu {
		width: 1%;
		white-space: nowrap;
	}
	.col-menu {
		text-align: right;
	}
	.name-link {
		padding: 0;
		border: 0;
		background: none;
		font: inherit;
		font-weight: 500;
		color: var(--color-accent);
		cursor: pointer;
		text-align: left;
	}
	.name-link:hover {
		text-decoration: underline;
	}
	.sub {
		margin-left: 4px;
		font-size: 12px;
		color: var(--color-text-muted);
	}
	.sub.line {
		display: block;
		margin-left: 0;
	}
	.mono {
		font-family: var(--font-mono);
		font-size: 13px;
	}
	.warn {
		color: var(--color-warning);
	}
	.lat-ok {
		color: var(--latency-color-ok, var(--color-success));
	}
	.lat-slow {
		color: var(--latency-color-slow, var(--color-warning));
	}
	.lat-fail {
		color: var(--latency-color-fail, var(--color-error));
	}
	.strip {
		display: inline-flex;
		gap: 2px;
		vertical-align: middle;
	}
	.strip i {
		width: 4px;
		height: 14px;
		border-radius: 1px;
		background: var(--color-success);
	}
	.strip i.fail {
		background: var(--color-error);
	}
	.strip i.empty {
		background: var(--color-bg-tertiary);
	}

	/* Телефон — как у TunnelTable: строка = [переключатель | две линии | ⋮]; узел и серия — в окне профиля. */
	@media (max-width: 760px) {
		thead,
		.col-node,
		.col-checks {
			display: none;
		}
		.profiles,
		tbody {
			display: block;
		}
		tbody tr {
			display: grid;
			grid-template-columns: auto minmax(0, 1fr) auto auto;
			grid-template-areas:
				'toggle name state menu'
				'toggle tunnel ping menu';
			align-items: center;
			column-gap: 8px;
			row-gap: 2px;
			padding: 8px 12px;
			border-bottom: 1px solid var(--color-border);
		}
		td {
			padding: 0;
			border: 0;
			min-width: 0;
		}
		.col-toggle {
			grid-area: toggle;
		}
		.col-name {
			grid-area: name;
			overflow: hidden;
			text-overflow: ellipsis;
			white-space: nowrap;
		}
		.col-tunnel {
			grid-area: tunnel;
			overflow: hidden;
			text-overflow: ellipsis;
			white-space: nowrap;
			font-size: 12px;
			color: var(--color-text-muted);
		}
		.col-state {
			grid-area: state;
		}
		.col-ping {
			grid-area: ping;
			font-size: 12px;
			text-align: right;
		}
		.col-menu {
			grid-area: menu;
		}
	}
</style>
