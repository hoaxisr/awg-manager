<!-- Строки соединений: список целиком и строки раскрытой группы. Нажатие — подробности. -->
<script lang="ts">
	import { Badge, Button, TableSortHeader } from '$lib/components/ui';
	import { localText, m } from '$lib/i18n';
	import { formatBytes, glueUnits } from '$lib/utils/format';
	import type { Row } from './api';
	import ProtoBadge from './ProtoBadge.svelte';
	import StateBadge from './StateBadge.svelte';
	import type { Sort } from './state.svelte';
	import { connKey, hostPort, killable } from './view';

	interface Props {
		rows: Row[];
		/** Названия маршрутов по ключу. */
		routes: Map<string, string>;
		busy: Set<string>;
		/** Нет — строки группы: без шапки. */
		sorting?: { sort: Sort; desc: boolean; onsort: (key: Sort) => void };
		onopen: (row: Row) => void;
		onkill: (row: Row) => void;
	}

	let { rows, routes, busy, sorting, onopen, onkill }: Props = $props();

	const port = (p: number) => (p ? `:${p}` : '');
	const act = (e: MouseEvent | undefined, run: () => void) => {
		e?.stopPropagation();
		run();
	};
</script>

{#snippet head(label: string, key: Sort)}
	{#if sorting}
		<TableSortHeader {label} sortKey={key} activeSortKey={sorting.sort} sortAsc={!sorting.desc} onchange={sorting.onsort} />
	{/if}
{/snippet}

<table class="kv-table conns" aria-label={m.m_connections_list()}>
	<!-- Ширины — здесь: у таблицы группы шапки нет, а столбцы стоят под столбцами соседней. -->
	<colgroup><col class="c-proto" /><col class="c-src" /><col /><col class="c-way" /><col class="c-state" /><col class="c-traffic" /><col class="c-act" /></colgroup>
	{#if sorting}
		<thead>
			<tr>
				<th></th>
				<th>{@render head(m.m_connections_source(), 'src')}</th>
				<th>{@render head(m.m_connections_destination(), 'dst')}</th>
				<th>{m.m_connections_route()}</th>
				<th class="state">{m.m_connections_state()}</th>
				<th class="kv-num">{@render head(m.m_connections_traffic(), 'bytes')}</th>
				<th></th>
			</tr>
		</thead>
	{/if}
	<tbody>
		{#each rows as r, i (`${connKey(r)} ${i}`)}
			<!-- Нажатие по строке — для мыши; с клавиатуры то же делает ссылка на источнике. -->
			<tr onclick={() => onopen(r)}>
				<td class="proto"><ProtoBadge proto={r.proto} /></td>
				<td class="src">
					<Button variant="link" class="conn-open" onclick={(e) => act(e, () => onopen(r))}>
						<span class:kv-mono={!r.client}>{r.client?.name ?? r.src}</span><span class="port">{port(r.srcPort)}</span>
					</Button>
					{#if r.client}<span class="kv-note kv-mono">{r.src}</span>{/if}
				</td>
				<td class="dst">
					<span class:kv-mono={!r.host}>{r.host ?? (r.dst.includes(':') && r.dstPort ? `[${r.dst}]` : r.dst)}</span><span class="port">{port(r.dstPort)}</span>
					{#each r.rules ?? [] as rule (rule.group)}<Badge variant="purple">{rule.group}</Badge>{/each}
					{#if r.engineGroup}<Badge variant="info">{r.engineGroup}</Badge>{/if}
					{#if r.engineRule}<Badge variant="info">{localText(r.engineRule)}</Badge>{/if}
					{#if r.host}<span class="kv-note kv-mono">{r.dst}</span>{/if}
				</td>
				<td class="way">
					{#if r.engineExit}
						{localText(r.engineExit.name)}<span class="kv-note">{m.m_connections_via_shoes()}</span>
					{:else}
						{routes.get(r.route) ?? r.route}
					{/if}
				</td>
				<td class="state"><StateBadge state={r.state} /></td>
				<td class="kv-num traffic">
					{glueUnits(`↓ ${formatBytes(r.bytesIn, 1)}`)}
					<span class="kv-note">{glueUnits(`↑ ${formatBytes(r.bytesOut, 1)}`)}</span>
				</td>
				<td class="kv-act">
					{#if killable(r)}
						<Button
							variant="link-danger"
							ariaLabel={m.m_connections_kill_one({ conn: `${hostPort(r.src, r.srcPort)} → ${hostPort(r.dst, r.dstPort)}` })}
							disabled={busy.has(connKey(r))}
							onclick={(e) => act(e, () => onkill(r))}>{m.m_connections_kill()}</Button
						>
					{/if}
				</td>
			</tr>
		{/each}
	</tbody>
</table>

<style>
	/* Ширины общие: у таблиц раскрытых групп столбцы стоят один под другим. */
	.conns {
		table-layout: fixed;
	}

	tr {
		cursor: pointer;
	}

	td {
		overflow-wrap: anywhere;
	}

	.c-proto {
		width: 72px;
	}

	.c-src {
		width: 21%;
	}

	.c-way {
		width: 14%;
	}

	.c-state {
		width: 132px;
	}

	.c-traffic {
		width: 104px;
	}

	.c-act {
		width: 108px;
	}

	/* Общая `.kv-act` сжимает ячейку под кнопку; здесь ширину задаёт столбец. */
	.conns td.kv-act {
		width: auto;
	}

	.port {
		color: var(--color-text-muted);
	}

	/* Ссылка на источнике читается текстом: цветных действий в строке одно — «Разорвать». */
	.src :global(.conn-open) {
		color: inherit;
		text-align: left;
	}

	/* Рядом с меню семи столбцам тесно: состояние остаётся в подробностях. */
	@media (min-width: 761px) and (max-width: 1160px) {
		.c-state {
			width: 0;
		}

		th.state,
		td.state {
			display: table-cell;
			padding: 0;
			font-size: 0;
		}

		.state :global(*) {
			display: none;
		}
	}

	@media (max-width: 760px) {
		.conns tbody tr {
			grid-template:
				'proto src traffic' auto 'proto dst traffic' auto 'proto way act' auto
				/ 52px minmax(0, 1fr) auto;
			align-items: start;
		}

		colgroup {
			display: none;
		}

		td.proto {
			grid-area: proto;
		}

		.src {
			grid-area: src;
		}

		.dst {
			grid-area: dst;
		}

		.way {
			grid-area: way;
		}

		.state {
			display: none;
		}

		.traffic {
			grid-area: traffic;
		}

		.kv-act {
			grid-area: act;
			justify-self: end;
		}
	}
</style>
