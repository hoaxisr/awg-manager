<script lang="ts">
	import type { Snippet } from 'svelte';
	import { m } from '$lib/i18n';
	import { TableSortHeader } from '$lib/components/ui';
	import TunnelRow from './TunnelRow.svelte';
	import type { TunnelColumn, TunnelRowView } from './types';

	interface Props {
		columns: TunnelColumn[];
		rows: TunnelRowView[];
		sortBy?: string;
		sortAsc?: boolean;
		onsort?: (key: string) => void;
		/** Ключ сортировки колонки «Имя»; нет — заголовок без сортировки. */
		nameSortKey?: string;
		/** Заголовок колонки имени; по умолчанию «Имя». */
		nameLabel?: string;
		/** Содержимое меню ⋮; получает строку и close(). */
		menu?: Snippet<[TunnelRowView, () => void]>;
		/** Содержимое раскрытой строки (row.expand.open). */
		expansion?: Snippet<[TunnelRowView]>;
		ariaLabel: string;
	}

	const uid = $props.id();
	let { columns, rows, sortBy, sortAsc = true, onsort, nameSortKey, nameLabel, menu: rowMenu, expansion, ariaLabel }: Props = $props();

	const hasPing = $derived(columns.some((c) => c.id === 'ping'));
</script>

<div class="table-box">
<table class="tunnel-table" aria-label={ariaLabel}>
	<thead>
		<tr>
			<th class="col-toggle"></th>
			<th class="col-name">
				{#if nameSortKey && onsort}
					<TableSortHeader
						label={nameLabel ?? m.tunnels_col_name()}
						sortKey={nameSortKey}
						activeSortKey={sortBy ?? null}
						{sortAsc}
						onchange={onsort}
					/>
				{:else}
					{nameLabel ?? m.tunnels_col_name()}
				{/if}
			</th>
			{#each columns as col (col.id === 'text' ? col.key : col.id)}
				<th class="col-{col.id}">
					{#if col.sortKey && onsort}
						<TableSortHeader
							label={col.label}
							sortKey={col.sortKey}
							activeSortKey={sortBy ?? null}
							{sortAsc}
							onchange={onsort}
						/>
					{:else}
						{col.label}
					{/if}
				</th>
			{/each}
			<th class="col-menu"></th>
		</tr>
	</thead>
	<tbody>
		{#each rows as row (row.key)}
			<TunnelRow {row} {columns} {hasPing} expansionId="{uid}-{row.key}" menu={rowMenu} {expansion} />
		{/each}
	</tbody>
</table>
</div>

<style>
	/* Складывается по ширине своего места, а не окна: рядом с меню страница уже окна. */
	.table-box {
		container-type: inline-size;
	}

	/* Контейнер — отдельный слой: меню нижней строки иначе ушло бы под следующий раздел. */
	.table-box:has(:global(.row-menu-list)) {
		position: relative;
		z-index: 1;
	}

	/* Шапка (th) — общая с .kv-table, в app.css. */
	.tunnel-table {
		width: 100%;
		border-collapse: collapse;
		font-size: 14px;
		color: var(--color-text-primary);
	}

	.col-toggle,
	.col-menu {
		width: 1%;
		white-space: nowrap;
	}

	.col-menu {
		text-align: right;
	}

	.col-ping {
		white-space: nowrap;
	}

	/* Пороги — как у TunnelRow. */
	@container (max-width: 870px) {
		th {
			padding-inline: 6px;
		}
	}

	@container (max-width: 760px) {
		thead {
			display: none;
		}
	}
</style>
