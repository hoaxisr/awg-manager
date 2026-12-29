<!-- Что открылось: способ по строке, сайт по столбцу; на телефоне — список под каждым способом. -->
<script lang="ts">
	import { m } from '$lib/i18n';
	import { baseOf, cellOf, type Verdict } from './checkWords';
	import type { CheckRes, StrategyProto } from './desyncTypes';

	interface Props {
		check: CheckRes;
		/** Название способа по номеру во вставке. */
		nameOf: (n: number) => string;
	}

	let { check, nameOf }: Props = $props();

	const protos = $derived((['tcp', 'quic'] as const).filter((p) => check.rows.some((r) => r.proto === p)));
	const label = (name: string, proto: StrategyProto) => (proto === 'quic' ? `${name} · QUIC` : name);
</script>

{#snippet cell(v: Verdict, host: string)}
	<td class={v.tone} data-host={host}>{v.text}</td>
{/snippet}

<table>
	<thead>
		<tr>
			<th scope="col">{m.m_firc_table_way()}</th>
			{#each check.sites as site (site.host)}<th scope="col">{site.host}</th>{/each}
		</tr>
	</thead>
	<tbody>
		{#each protos as proto (proto)}
			<tr>
				<th scope="row">{label(m.m_firc_way_none(), proto)}</th>
				{#each check.sites as site (site.host)}{@render cell(baseOf(site[proto]), site.host)}{/each}
			</tr>
		{/each}
		{#each check.rows as row (row.n)}
			<tr>
				<th scope="row">{label(nameOf(row.n), row.proto)}</th>
				{#each check.sites as site, i (site.host)}{@render cell(cellOf(row.cells[i], site[row.proto]), site.host)}{/each}
			</tr>
		{/each}
	</tbody>
</table>

<style>
	table {
		width: 100%;
		border-collapse: collapse;
		table-layout: fixed;
		font-size: 13px;
		overflow-wrap: anywhere;
	}

	th,
	td {
		padding: 8px 6px;
		border-bottom: 1px solid var(--color-border);
		text-align: left;
		vertical-align: top;
		font-weight: 400;
	}

	thead th {
		color: var(--color-text-muted);
	}

	th:first-child {
		padding-left: 0;
	}

	.good {
		color: var(--color-success);
	}

	.bad {
		color: var(--color-error);
	}

	@media (max-width: 760px) {
		thead {
			display: none;
		}

		table,
		tbody,
		tr,
		th,
		td {
			display: block;
		}

		tr {
			padding: 8px 0;
			border-bottom: 1px solid var(--color-border);
		}

		th,
		td {
			padding: 2px 0;
			border: 0;
		}

		th {
			font-weight: 500;
		}

		td {
			display: flex;
			justify-content: space-between;
			gap: 12px;
		}

		td::before {
			content: attr(data-host);
			color: var(--color-text-muted);
		}
	}
</style>
