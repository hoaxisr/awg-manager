<!-- Закладка «Не открываются»: поиск таких сайтов, найденное и уже добавленное. -->
<script lang="ts">
	import Notice from '$lib/components/routing/Notice.svelte';
	import { LoadError, LoadingSpinner } from '$lib/components/layout';
	import { Button, Dropdown, RowMenu, RowMenuItem, StatusDot, Toggle } from '$lib/components/ui';
	import Plate from '$lib/components/ui/Plate.svelte';
	import { m } from '$lib/i18n';
	import { formatRelativeTime } from '$lib/utils/format';
	import { serverNow } from '$lib/utils/serverClock';
	import { errorView } from './errors';
	import type { AutolistStore } from './autolist.svelte';
	import type { Group } from './groupTypes';
	import UnopenedLists from './UnopenedLists.svelte';
	import { addedRows, addressRows, foundRows } from './unopenedRows';

	interface Props {
		store: AutolistStore;
		groups: Group[];
		/** Маршрутизация работает: иначе читать не у кого. */
		on: boolean;
		readonly?: boolean;
	}

	let { store, groups, on, readonly = false }: Props = $props();

	const settings = $derived(store.settings);
	const state = $derived(store.state);
	const found = $derived(foundRows(state, store.hosts));
	const added = $derived(addedRows(groups));
	const addresses = $derived(addressRows(state, groups, store.hosts));
	const refusal = $derived(store.actionError === null ? null : errorView(store.actionError));
	// Группам с ответом вместо маршрута имена направить некуда.
	const targets = $derived(
		groups
			.filter((g) => !['block', 'dns', 'hosts'].includes([g.interface].flat()[0]) || g.id === settings?.group)
			.map((g) => ({ value: g.id, label: g.name || m.m_firc_group_unnamed() })),
	);
	const MODES = [
		{ value: 'candidates' as const, label: m.m_firc_un_mode_offer() },
		{ value: 'add' as const, label: m.m_firc_un_mode_add() },
	];
</script>

{#if !on}
	<Plate>{m.m_firc_un_off()}</Plate>
{:else}
	{#if store.error}
		<LoadError title={m.m_firc_un_load()} error={store.error} onretry={store.load} />
	{/if}
	{#if !state || !settings}
		{#if !store.error}<LoadingSpinner />{/if}
	{:else}
		<section class="ctl">
			<Toggle
				size="sm"
				spinner="overlay"
				controlled
				checked={settings.enabled}
				loading={store.pending.has('enabled')}
				disabled={readonly || store.pending.has('enabled')}
				label={m.m_firc_un_search()}
				onchange={(next) => void store.setEnabled(next)}
			/>
			<div class="pair">
				<Dropdown
					label={m.m_firc_un_mode()}
					value={settings.mode}
					options={MODES}
					disabled={readonly || store.pending.has('mode')}
					fullWidth
					onchange={(mode) => void store.setMode(mode)}
				/>
				<Dropdown
					label={m.m_firc_un_group()}
					value={settings.group}
					options={targets}
					placeholder={m.m_firc_un_group_pick()}
					disabled={readonly || store.pending.has('group')}
					fullWidth
					onchange={(group) => void store.setGroup(group)}
				/>
			</div>
		</section>

		{#if refusal}
			<Notice tone="error" details={refusal.details}>{refusal.text}</Notice>
		{/if}
		{#if state.enabled && !state.running}
			<Notice tone="warn" details={state.whyOff}>{m.m_firc_un_not_running()}</Notice>
		{/if}
		{#if state.wanWarning}
			<Notice tone="warn" details={state.wanWarning}>{m.m_firc_un_wan()}</Notice>
		{/if}
		{#if state.running}
			<p class="kv-muted sum">
				{m.m_firc_un_summary({ failures: state.failuresDay, added: state.addedHour, probes: state.probes.usedHour })}
			</p>
		{/if}

		{#if !settings.enabled}
			<Plate>{m.m_firc_un_disabled()}</Plate>
		{:else}
			<h2 class="kv-title">{m.m_firc_un_found()}</h2>
			{#if !found.length}
				<Plate>{m.m_firc_un_none()}</Plate>
			{:else}
				<table class="kv-table found">
					<thead>
						<tr>
							<th>{m.m_firc_un_site()}</th>
							<th>{m.m_firc_un_what()}</th>
							<th>{m.m_firc_un_who()}</th>
							<th class="num">{m.m_firc_un_fails()}</th>
							<th>{m.m_firc_un_last()}</th>
							<th></th>
						</tr>
					</thead>
					<tbody>
						{#each found as row (row.domain)}
							{@const busy = store.pending.has(row.domain)}
							{@const stuck = busy || !state.running || row.checking}
							<tr>
								<td class="nm"><b>{row.domain}</b></td>
								<td class="why">
									<span class="cell">
										<StatusDot variant={row.checking ? 'muted' : 'warning'} />
										<span>{row.why}{#if row.note}<small>{row.note}</small>{/if}</span>
									</span>
								</td>
								<td class="who">{row.who}</td>
								<td class="num hide">{row.fails}</td>
								<td class="hide">{formatRelativeTime(new Date(row.lastAt * 1000), serverNow())}</td>
								<td class="act">
									{#if !readonly}
										<span class="cell">
											<Button size="sm" disabled={stuck} onclick={() => void store.add(row.domain)}>{m.m_firc_un_add()}</Button>
											<RowMenu ariaLabel={m.m_firc_un_actions({ site: row.domain })}>
												{#snippet menu(close: () => void)}
													<RowMenuItem {close} disabled={stuck} onclick={() => void store.probe(row.domain, row.host)}>{m.m_firc_un_probe()}</RowMenuItem>
													<RowMenuItem {close} disabled={busy} onclick={() => void store.dismiss(row.domain)}>{m.m_firc_un_dismiss()}</RowMenuItem>
													<RowMenuItem {close} disabled={busy} onclick={() => void store.never(row.domain)}>{m.m_firc_un_never()}</RowMenuItem>
												{/snippet}
											</RowMenu>
										</span>
									{/if}
								</td>
							</tr>
						{/each}
					</tbody>
				</table>
			{/if}
		{/if}

		<UnopenedLists {store} {state} {added} {addresses} {readonly} />
	{/if}
{/if}

<style>
	.ctl {
		display: grid;
		grid-template-columns: minmax(0, 1fr) minmax(0, 1.4fr);
		align-items: center;
		gap: 16px;
		padding: 16px;
		border: 1px solid var(--color-border);
		border-radius: var(--radius);
		background: var(--color-bg-secondary);
	}

	.pair {
		display: grid;
		grid-template-columns: repeat(2, minmax(0, 1fr));
		gap: 12px;
	}

	.sum {
		margin: 10px 0 0;
	}

	h2 {
		margin: 22px 0 10px;
	}

	.found {
		margin-top: 0;
	}

	/* Не `anywhere`: на средней ширине он рвал бы слова пополам. */
	.found td {
		overflow-wrap: break-word;
	}

	b {
		font-weight: 500;
	}

	.cell {
		display: flex;
		align-items: center;
		gap: 12px;
	}

	small {
		display: block;
		font-size: 13px;
		color: var(--color-text-muted);
	}

	.num {
		text-align: right;
	}

	.act {
		width: 1%;
		white-space: nowrap;
	}

	.act .cell {
		justify-content: flex-end;
		gap: 4px;
	}

	@media (max-width: 760px) {
		.ctl,
		.pair {
			grid-template-columns: minmax(0, 1fr);
		}

		.found td {
			overflow-wrap: anywhere;
		}

		.found tr {
			grid-template: 'nm nm' auto 'why why' auto 'who act' auto / minmax(0, 1fr) auto;
		}

		.nm {
			grid-area: nm;
		}

		.why {
			grid-area: why;
		}

		.who {
			grid-area: who;
		}

		.act {
			grid-area: act;
			width: auto;
		}

		.hide {
			display: none;
		}
	}
</style>
