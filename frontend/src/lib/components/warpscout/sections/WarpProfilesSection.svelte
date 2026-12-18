<script lang="ts">
	import { m } from '$lib/i18n';
	import { Badge, Button, ConfirmModal, FieldHint, RadioGroup, RowMenu, RowMenuItem, Toggle } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import type { WarpConfig, WarpProfileMode } from '$lib/types/warpscout';
	import WarpProfileEditor from '../editors/WarpProfileEditor.svelte';
	import type { FreeVpnState } from '../freeVpnState.svelte';
	import {
		buildSparkBars,
		countryFlag,
		formatSlaPct,
		formatUptime,
		humanizeSwapReason,
		latencyTone,
		parseGoTime,
		profileStatePlate,
		sanitizeConfig,
		setProfileEnabled,
		setProfileMode,
	} from '../warpscoutUi';

	interface Props {
		st: FreeVpnState;
	}

	let { st }: Props = $props();

	// undefined — окно закрыто, null — новый профиль.
	let editing = $state<string | null | undefined>(undefined);
	let deleteId = $state<string | null>(null);
	let deleting = $state(false);

	const config = $derived(st.ws?.config ?? null);
	const profiles = $derived(config?.profiles ?? []);
	const watchById = $derived(new Map((st.ws?.watch ?? []).map((w) => [w.profileId, w])));
	const statsById = $derived(new Map((st.ws?.stats ?? []).map((s) => [s.profileId, s])));
	const deleteName = $derived(profiles.find((p) => p.id === deleteId)?.name ?? '');
	// В режиме «один» переключатель выбирает активный профиль, в «несколько» — включает.
	const toggleLabel = $derived(
		config?.profileMode === 'single' ? m.warpscout_toggle_active() : m.warpscout_toggle_enabled(),
	);

	const modeOptions = $derived<{ value: WarpProfileMode; label: string }[]>([
		{ value: 'single', label: m.freevpn_mode_single() },
		{ value: 'multi', label: m.freevpn_mode_multi() },
	]);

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

		<RadioGroup
			label={m.freevpn_mode_label()}
			name="warp-profile-mode"
			value={config.profileMode}
			options={modeOptions}
			disabled={st.saving}
			controlled
			onchange={(mode) => void saveWith((c) => setProfileMode(c, mode))}
		/>
		<!-- «?» — сразу за текстом подписи: подпись строчная, а не блок во всю строку. -->
		<div class="check-row">
			<input
				id="warp-autorename"
				type="checkbox"
				checked={config.autoRename !== false}
				disabled={st.saving}
				onchange={changeAutoRename}
			/>
			<span class="check-text">
				<label for="warp-autorename">{m.warpscout_autorename_toggle()}</label>
				<FieldHint
					text={m.warpscout_autorename_tip()}
					ariaLabel={m.ui_field_help_aria({ label: m.warpscout_autorename_toggle() })}
				/>
			</span>
		</div>

		<div class="kv-actions">
			<Button onclick={() => (editing = null)}>{m.freevpn_add_profile()}</Button>
		</div>

		{#if profiles.length === 0}
			<div class="kv-plate">{m.warpscout_empty_profiles()}</div>
		{:else}
			<table class="kv-table" aria-label={m.freevpn_profiles_title()}>
				<thead>
					<tr>
						<th class="col-toggle">{toggleLabel}</th>
						<th>{m.freevpn_col_profile()}</th>
						<th>{m.freevpn_col_tunnel()}</th>
						<th>{m.freevpn_col_node()}</th>
						<th>{m.freevpn_col_ping()}</th>
						<th>{m.freevpn_col_checks()}</th>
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
						{@const plate = profileStatePlate(p.enabled, watch?.state)}
						{@const ep = watch?.endpoint || tgt?.endpoint || stats?.currentEndpoint || ''}
						<tr>
							<td class="col-toggle">
								<span title={toggleLabel}>
									<Toggle
										size="sm"
										checked={p.enabled}
										controlled
										disabled={st.saving}
										ariaLabel={`${toggleLabel}: ${p.name}`}
										onchange={(on) => void saveWith((c) => setProfileEnabled(c, p.id, on))}
									/>
								</span>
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
									<span class="sub line node-sub">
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
								<Badge state={plate.plate}>{plate.label}</Badge>
								{#if p.enabled && watch?.message}
									<span class="sub line state-msg">{humanizeSwapReason(watch.message)}</span>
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
		<WarpProfileEditor {st} profileId={editing} onclose={() => (editing = undefined)} />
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
	}
	.check-row input {
		flex-shrink: 0;
		width: 16px;
		height: 16px;
		margin: 0;
		accent-color: var(--color-accent);
		cursor: pointer;
	}
	.check-text label {
		display: inline;
		margin: 0;
		font: inherit;
		color: inherit;
		cursor: pointer;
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
	.state-msg {
		margin-top: 4px;
		color: var(--color-warning);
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

	/* Телефон — как у TunnelTable: [переключатель | строки | ⋮]. Строка 1 — профиль
	   и состояние (с сообщением сторожа), строка 2 — туннель, строка 3 — endpoint
	   узла целиком: адрес внутри не переносится. Пинг и серия проверок — в окне
	   профиля. */
	@media (max-width: 760px) {
		.col-ping,
		.col-checks,
		.sub.node-sub {
			display: none;
		}
		tbody tr {
			grid-template-columns: auto minmax(0, 1fr) minmax(0, 1fr) auto;
			grid-template-areas:
				'toggle name state menu'
				'toggle tunnel tunnel menu'
				'toggle node node menu';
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
		.col-node {
			grid-area: node;
			min-width: 0;
			overflow: hidden;
			white-space: nowrap;
			text-overflow: ellipsis;
		}
		.col-node .mono {
			font-size: 12px;
		}
		.col-state {
			grid-area: state;
			min-width: 0;
			overflow-wrap: break-word;
			text-align: right;
		}
		.col-menu {
			grid-area: menu;
		}
	}
</style>
