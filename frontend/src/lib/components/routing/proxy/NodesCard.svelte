<!-- «Узлы» у обоих движков: состояние, задержка, скорость, выключатель и действия с узлом. -->
<script lang="ts" module>
	export interface NodeItem {
		key: string;
		/** Код страны; `null` — не узнали. */
		flag: string | null;
		name: string;
		dot: 'success' | 'warning' | 'error' | 'muted';
		state: string;
		/** Почему не отвечает или не используется. */
		why?: string;
		/** Слова движка под причиной, приглушённо. */
		whyMore?: string;
		ms?: number;
		mbps?: number;
		on: boolean;
		/** Движок его не берёт: проверять и мерить нечего. */
		skipped?: boolean;
		/** Узел, по которому идёт трафик: выключить — с вопросом. */
		carries?: boolean;
		/** Выбран человеком: выбирать его ещё раз незачем. */
		picked?: boolean;
	}
</script>

<script lang="ts">
	import { Button, ConfirmModal, Input, RowMenu, RowMenuItem, StatusDot, Toggle } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import PageCard from '../PageCard.svelte';
	import Latency from './Latency.svelte';
	import NodeFlag from './NodeFlag.svelte';
	import { FOLD_OVER, nodesShown } from './nodesShown';
	import Speed from './Speed.svelte';

	interface Props {
		rows: NodeItem[];
		readonly?: boolean;
		/** Прокси выключен: проверить и измерить нечем. */
		off?: boolean;
		/** Ключи узлов, у которых выключатель пишется. */
		writing?: ReadonlySet<string>;
		probing?: boolean;
		/** Узлов нет — что об этом сказать. */
		empty?: string;
		onprobe: (key?: string) => void;
		/** Без него замера скорости нет: ни столбца, ни пункта меню. */
		onmeasure?: (key: string) => void;
		/** Есть — узел выбирают руками: нажатием по имени или из меню. */
		onpick?: (key: string) => void;
		/** Поле поиска по имени, когда узлов много. */
		search?: boolean;
		ontoggle: (key: string, on: boolean) => void;
	}

	/** Короткий список виден целиком: искать нечего. */
	const SEARCH_FROM = 9;

	let {
		rows,
		readonly = false,
		off = false,
		writing = new Set(),
		probing = false,
		empty,
		onprobe,
		onmeasure,
		onpick,
		search = false,
		ontoggle,
	}: Props = $props();

	let needle = $state('');
	const searching = $derived(search && rows.length >= SEARCH_FROM);
	let all = $state(false);
	const query = $derived(searching ? needle : '');
	const shown = $derived(nodesShown(rows, query, all));
	const pickable = (row: NodeItem) => !!onpick && !readonly && !off && !row.picked && row.on && !row.skipped;

	let leaving = $state.raw<NodeItem | null>(null);
	/** Последний работающий выключатель: без него прокси останется без узлов. */
	const last = (row: NodeItem) => row.on && !row.skipped && rows.filter((r) => r.on && !r.skipped).length === 1;
	const fastest = $derived(Math.max(0, ...rows.map((r) => r.mbps ?? 0)));
</script>

<PageCard id="nodes" title={m.m_proxy_nodes()}>
	{#snippet actions()}
		{#if !readonly}
			<Button size="md" loading={probing} disabled={off || !rows.length} onclick={() => onprobe()}>{m.m_proxy_probe_all()}</Button>
		{/if}
	{/snippet}
	{#if !rows.length}
		<p class="kv-muted">{empty ?? m.m_proxy_no_nodes()}</p>
	{:else}
		{#if searching}
			<Input type="search" ariaLabel={m.m_proxy_search()} placeholder={m.m_proxy_search()} value={needle} oninput={(v) => (needle = v)} fullWidth />
		{/if}
		<table class="kv-table">
			<thead>
				<tr>
					<th>{m.m_proxy_node()}</th>
					<th class="num">{m.m_proxy_latency()}</th>
					{#if onmeasure}<th class="num">{m.m_proxy_speed()}</th>{/if}
					<th></th>
					<th></th>
				</tr>
			</thead>
			<tbody>
				{#each shown as row (row.key)}
					<tr class:off={!row.on} data-node={row.key}>
						<td class="node">
							<div class="cell">
								<NodeFlag code={row.flag} />
								<span class="text">
									<span class="name">
										{#if pickable(row)}<Button variant="link" onclick={() => onpick!(row.key)}>{row.name}</Button>{:else}{row.name}{/if}
									</span>
									<small><StatusDot variant={row.dot} size="sm" /> {row.state}</small>
									{#if row.why}<small class="why">{row.why}</small>{/if}
									{#if row.whyMore}<small>{row.whyMore}</small>{/if}
								</span>
							</div>
						</td>
						<td class="num ms"><Latency ms={row.ms} /></td>
						{#if onmeasure}<td class="num speed"><Speed mbps={row.mbps} max={fastest} /></td>{/if}
						<td class="shut switch">
							<Toggle
								size="sm"
								spinner="overlay"
								controlled
								checked={row.on}
								loading={writing.has(row.key)}
								disabled={readonly || writing.size > 0}
								ariaLabel={m.m_proxy_node_toggle({ name: row.name })}
								onchange={(on) => (!on && (row.carries || last(row)) ? (leaving = row) : ontoggle(row.key, on))}
							/>
						</td>
						<td class="shut more">
							{#if !readonly}
									<RowMenu ariaLabel={m.m_proxy_menu({ name: row.name })}>
									{#snippet menu(close: () => void)}
										{#if onpick}
											<RowMenuItem {close} disabled={!pickable(row)} onclick={() => onpick(row.key)}>{m.m_proxy_pick()}</RowMenuItem>
										{/if}
										<RowMenuItem {close} disabled={off || probing || !row.on || row.skipped} onclick={() => onprobe(row.key)}>{m.m_proxy_probe()}</RowMenuItem>
										{#if onmeasure}
											<RowMenuItem {close} disabled={off || !row.on || row.skipped} onclick={() => onmeasure(row.key)}>{m.m_proxy_measure()}</RowMenuItem>
										{/if}
									{/snippet}
								</RowMenu>
								{/if}
						</td>
					</tr>
				{/each}
			</tbody>
		</table>
		{#if !shown.length}<p class="kv-muted">{m.common_nothing_found()}</p>{/if}
		{#if rows.length > FOLD_OVER && !query.trim()}
			<div class="kv-links">
				<Button variant="link" ariaExpanded={all} onclick={() => (all = !all)}>
					{all ? m.m_proxy_show_less() : m.m_proxy_show_all({ count: rows.length })}
				</Button>
			</div>
		{/if}
	{/if}
</PageCard>

<ConfirmModal
	open={leaving !== null}
	title={m.m_proxy_node_off_title({ name: leaving?.name ?? '' })}
	message={leaving && last(leaving) ? m.m_proxy_node_last_text() : m.m_proxy_node_off_text()}
	confirmLabel={m.m_proxy_node_off()}
	onConfirm={() => {
		const key = leaving!.key;
		leaving = null;
		ontoggle(key, false);
	}}
	onClose={() => (leaving = null)}
/>

<style>
	table {
		margin-top: 0;
	}

	/* `.kv-table` — чтобы перевесить app.css: иначе решает порядок загрузки стилей. */
	th,
	.kv-table td {
		padding-left: 0;
		padding-right: 12px;
	}

	.cell {
		display: flex;
		align-items: center;
		gap: 12px;
	}

	.text {
		min-width: 0;
		overflow-wrap: anywhere;
	}

	.name {
		display: block;
	}

	/* Имя-кнопка переносится, как обычное: слева. */
	.name :global(.kv-link) {
		text-align: left;
	}

	small {
		display: block;
		font-size: 13px;
		color: var(--color-text-muted);
	}

	small.why {
		color: var(--color-error);
	}

	tr.off .cell,
	tr.off td.num {
		opacity: 0.55;
	}

	.num {
		text-align: right;
		white-space: nowrap;
	}

	.shut {
		width: 1%;
		white-space: nowrap;
	}

	/* Телефон: задержка и скорость — под узлом, выключатель и меню справа. */
	@media (max-width: 760px) {
		thead {
			display: none;
		}

		.kv-table tbody tr {
			display: grid;
			grid-template-columns: minmax(0, 1fr) auto auto;
			grid-template-areas:
				'node toggle menu'
				'ms toggle menu'
				'speed toggle menu';
			align-items: center;
			column-gap: 12px;
		}

		.kv-table td {
			padding: 2px 0;
			border: 0;
		}

		.kv-table tbody tr {
			padding: 8px 0;
			border-top: 1px solid var(--color-border);
		}

		td.node {
			grid-area: node;
		}

		td.ms,
		td.speed {
			/* Под именем, а не под флагом. */
			padding-left: 40px;
			text-align: left;
		}

		td.ms {
			grid-area: ms;
		}

		td.speed {
			grid-area: speed;
		}

		/* Не измерено — строку не занимать. */
		td.num:has(> :global(.none)) {
			display: none;
		}

		td.switch {
			grid-area: toggle;
		}

		td.more {
			grid-area: menu;
		}
	}
</style>
