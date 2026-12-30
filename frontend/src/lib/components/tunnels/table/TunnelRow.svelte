<script lang="ts">
	// Строка таблицы туннелей и строка раскрытия под ней. Стоит внутри <tbody>
	// TunnelTable: поэтому телефонная сетка пишет :global(tbody).
	import type { Snippet } from 'svelte';
	import { ChevronDown, ChevronRight } from 'lucide-svelte';
	import { m } from '$lib/i18n';
	import { Toggle, RowMenu, IconButton } from '$lib/components/ui';
	import TunnelName from './TunnelName.svelte';
	import TunnelCells from './TunnelCells.svelte';
	import type { TunnelColumn, TunnelRowView } from './types';

	interface Props {
		row: TunnelRowView;
		columns: TunnelColumn[];
		hasPing: boolean;
		/** id строки раскрытия — для aria-controls. */
		expansionId: string;
		menu?: Snippet<[TunnelRowView, () => void]>;
		expansion?: Snippet<[TunnelRowView]>;
	}

	let { row, columns, hasPing, expansionId, menu: rowMenu, expansion }: Props = $props();
</script>

<tr class:row-open={row.expand?.open && expansion} class:has-ping={hasPing}>
	<td class="col-toggle">
		{#if row.toggle}
			<span title={row.toggle.title}>
				<Toggle
					size="sm"
					checked={row.toggle.checked}
					mixed={row.toggle.mixed}
					loading={row.toggle.busy}
					disabled={row.toggle.disabled}
					ariaLabel={row.name}
					spinner="overlay"
					controlled
					onchange={() => row.toggle?.onchange()}
				/>
			</span>
		{/if}
	</td>
	<td class="col-name row-line1">
		{#if row.expand}
			<button
				type="button"
				class="expander hit-area"
				aria-expanded={row.expand.open}
				aria-label={row.expand.open ? m.tunnels_row_collapse_aria({ name: row.name }) : m.tunnels_row_expand_aria({ name: row.name })}
				aria-controls={row.expand.open ? expansionId : undefined}
				onclick={row.expand.ontoggle}
			>
				{#if row.expand.open}
					<ChevronDown size={14} aria-hidden="true" />
				{:else}
					<ChevronRight size={14} aria-hidden="true" />
				{/if}
			</button>
		{/if}
		<TunnelName {row} />
	</td>
	<TunnelCells {row} {columns} />
	<td class="col-menu">
		{#if row.quick}
			{@const quick = row.quick}
			<IconButton ariaLabel={quick.disabled ? `${quick.label}: ${quick.disabled}` : quick.label} title={quick.disabled ?? quick.label} disabled={!!quick.disabled} onclick={quick.onclick}>
				<quick.icon size={16} />
			</IconButton>
		{/if}
		{#if rowMenu}
			<RowMenu ariaLabel={m.tunnels_row_menu()}>
				{#snippet menu(close)}
					{@render rowMenu(row, close)}
				{/snippet}
			</RowMenu>
		{/if}
	</td>
</tr>
{#if row.expand?.open && expansion}
	<tr class="row-expansion" id={expansionId}>
		<td colspan={columns.length + 3}>{@render expansion(row)}</td>
	</tr>
{/if}

<style>
	/* Отступы и линии — всех ячеек строки, и тех, что рисует TunnelCells. */
	tr > :global(td) {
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

	.expander {
		display: inline-flex;
		margin-right: 4px;
		padding: 2px;
		border: 0;
		background: none;
		color: var(--color-text-muted);
		cursor: pointer;
		vertical-align: middle;
	}

	.expander:focus-visible {
		outline: 2px solid var(--color-accent);
		outline-offset: 1px;
		border-radius: var(--radius-sm);
	}

	tr.row-open > :global(td) {
		border-bottom: 0;
	}

	.row-expansion td {
		background: var(--color-bg-secondary);
	}

	@container (max-width: 870px) {
		tr > :global(td) {
			padding-inline: 6px;
		}
	}

	/* Узкое место (телефон, планшет, окно 1024 рядом с меню): строка = [переключатель | две линии | ⋮]. */
	@container (max-width: 760px) {
		:global(tbody) tr {
			display: grid;
			/* Состояние — своей строкой и с переносом: справа от имени оно обрезалось до двух слов. */
			grid-template-columns: auto minmax(40%, 1fr) auto auto;
			grid-template-areas:
				'toggle name name menu'
				'toggle state state menu'
				'toggle type traffic menu';
			align-items: center;
			column-gap: 8px;
			row-gap: 2px;
			padding: 8px 12px;
			border-bottom: 1px solid var(--color-border);
		}

		tr > :global(td) {
			padding: 0;
			border: 0;
		}

		:global(tbody) tr.row-open {
			border-bottom: 0;
		}

		:global(tbody) tr.row-expansion {
			display: block;
			padding: 8px 12px;
		}

		:global(tbody) tr.row-expansion td {
			display: block;
			width: 100%;
		}

		:global(tbody) tr .col-toggle {
			grid-area: toggle;
		}

		/* Имя сжимается с многоточием, точка, замок и кнопка копирования сохраняют размер. */
		:global(tbody) tr .col-name {
			grid-area: name;
			display: flex;
			align-items: center;
			min-width: 0;
			/* По вертикали не режем: зона нажатия кнопки копирования выше строки. */
			overflow: clip visible;
			white-space: nowrap;
		}

		:global(tbody) tr .col-menu {
			grid-area: menu;
			/* Две кнопки — столбиком: рядом они отнимают место у трафика. */
			display: flex;
			flex-direction: column;
			align-items: center;
		}
	}
</style>
