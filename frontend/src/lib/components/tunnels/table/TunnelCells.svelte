<script lang="ts">
	// Ячейки колонок одной строки TunnelTable: <td> и их вид, на телефоне —
	// место в сетке строки (сама сетка — в TunnelRow).
	import { Eye, EyeOff } from 'lucide-svelte';
	import { m } from '$lib/i18n';
	import { glueUnits } from '$lib/utils/format';
	import { Badge, PingButton, StatusDot, type StatusDotVariant } from '$lib/components/ui';
	import type { RowTone, TunnelColumn, TunnelRowView } from './types';

	const DOT: Record<RowTone, StatusDotVariant> = { success: 'success', warning: 'warning', danger: 'error', muted: 'muted' };

	let { row, columns }: { row: TunnelRowView; columns: TunnelColumn[] } = $props();
</script>

{#each columns as col (col.id === 'text' ? col.key : col.id)}
	{#if col.id === 'type'}
		<td class="col-type row-line2">
			<span>{row.type ?? ''}</span>
			{#if row.typeSub}<span class="sub sub-line" class:wide-only={row.typeSubWide}><span class="sub-dot">{' '}·{'\u00a0'}</span>{row.typeSub}</span>{/if}
		</td>
	{:else if col.id === 'server'}
		<td class="col-server" class:col-phone={col.phone} class:masked={row.server?.hidden}>
			{#if row.server}
				{#if !row.server.hidden}
					<span>{row.server.host}{row.server.port ? ':' + row.server.port : ''}</span>
				{:else}
					<span class="sub">••••••••</span>
				{/if}
				<button
					type="button"
					class="eye hit-area"
					aria-label={row.server.hidden ? m.common_show() : m.common_hide()}
					title={row.server.hidden ? m.common_show() : m.common_hide()}
					onclick={row.server.ontoggle}
				>
					{#if row.server.hidden}
						<EyeOff size={12} aria-hidden="true" />
					{:else}
						<Eye size={12} aria-hidden="true" />
					{/if}
				</button>
			{/if}
		</td>
	{:else if col.id === 'node'}
		<td class="col-node sub" class:col-phone={col.phone}>{row.node ?? ''}</td>
	{:else if col.id === 'state'}
		<td class="col-state row-line1" class:wide-only-cell={row.state?.wide} title={row.state?.title ?? row.state?.label}>
			{#if row.state}{#if row.state.badge}<Badge state={row.state.badge}>{row.state.label}</Badge>{:else if row.state.dot}<span class="dotted"><StatusDot variant={DOT[row.state.tone]} /> {glueUnits(row.state.label)}</span>{:else}<span class="state tone-{row.state.tone}">{glueUnits(row.state.label)}</span>{/if}{#if row.state.sub}<span class="sub sub-line"><span class="sub-dot">{' '}·{'\u00a0'}</span>{glueUnits(row.state.sub)}</span>{/if}{#if row.state.action}<a class="sub sub-line" href={row.state.action.href}>{row.state.action.label}</a>{/if}{/if}
		</td>
	{:else if col.id === 'ping'}
		<td class="col-ping">
			{#if row.ping}
				<PingButton
					label={row.ping.label}
					state={row.ping.state}
					title={row.ping.title}
					checking={row.ping.checking}
					ariaLabel={m.tunnel_ping_aria({ name: row.name, ping: row.ping.label })}
					refreshIcon
					onclick={row.ping.onclick}
				/>
			{/if}
		</td>
	{:else if col.id === 'text'}
		{@const cell = row.cells?.[col.key]}
		{#if typeof cell === 'object'}
			<td class="col-text" class:col-phone={col.phone} title={cell.title}><span class="state tone-{cell.tone}">{glueUnits(cell.text)}</span></td>
		{:else}
			<td class="col-text" class:col-phone={col.phone}>{glueUnits(cell ?? '')}</td>
		{/if}
	{:else if col.id === 'traffic'}
		<!-- Каждое значение — неразрывно: иначе «бит/с» рвётся после «/». -->
		<td class="col-traffic row-line2" class:wide-only-cell={row.trafficWide}>
			{#each glueUnits(row.traffic ?? '').split(' ') as part, i (i)}{#if i}{' '}{/if}<span class="rate-part">{part}</span>{/each}
		</td>
	{/if}
{/each}

<style>
	td.col-server {
		font-family: var(--font-mono);
	}

	.sub {
		color: var(--color-text-muted);
	}

	.dotted {
		display: inline-flex;
		align-items: center;
		gap: 8px;
	}

	/* В таблице второстепенная часть — своей строкой; точка нужна только в строку на телефоне. */
	.sub-line {
		display: block;
	}

	.sub-dot {
		display: none;
	}

	/* Пояснение приходит извне (компонент, ядро) и бывает одним длинным словом: таблицу оно не растягивает. */
	.col-state .sub-line {
		overflow-wrap: anywhere;
	}

	.col-ping {
		white-space: nowrap;
	}

	.eye {
		display: inline-flex;
		margin-left: 6px;
		padding: 2px;
		border: 0;
		background: none;
		color: var(--color-text-muted);
		cursor: pointer;
		vertical-align: middle;
	}

	.rate-part {
		white-space: nowrap;
	}

	a.sub-line {
		color: var(--color-accent);
	}

	.state.tone-success {
		color: var(--color-success);
	}

	.state.tone-warning {
		color: var(--color-warning);
	}

	.state.tone-danger {
		color: var(--color-error);
	}

	.state.tone-muted {
		color: var(--color-text-muted);
	}

	@container (min-width: 871px) {
		.masked {
			white-space: nowrap;
		}
	}

	/* Планшет и узкое окно: без этого таблица не помещается. */
	@container (max-width: 870px) {
		.wide-only {
			display: none;
		}
	}

	@container (max-width: 760px) {
		.col-server:not(.col-phone),
		.col-node:not(.col-phone),
		.col-text:not(.col-phone) {
			display: none;
		}

		.sub-line,
		.sub-dot {
			display: inline;
		}

		.sub-line.wide-only {
			display: none;
		}

		a.sub-line {
			margin-left: 8px;
		}

		:global(tbody tr) .col-state {
			grid-area: state;
			min-width: 0;
			overflow-wrap: anywhere;
			font-size: 13px;
		}

		/* Колонка «Пинг» есть — состояние уступает ей место справа. */
		:global(tbody tr.has-ping) .col-state {
			grid-column: 2;
		}

		:global(tbody tr) .col-ping {
			grid-row: 2;
			grid-column: 3;
			justify-self: end;
		}

		:global(tbody tr) .col-type {
			grid-area: type;
			min-width: 0;
			overflow-wrap: anywhere;
			font-size: 12px;
			color: var(--color-text-muted);
		}

		:global(tbody tr) .wide-only-cell {
			display: none;
		}

		:global(tbody tr) .col-traffic {
			grid-area: traffic;
			/* Значения неразрывны (.rate-part) — перенос только между ↓ и ↑. */
			font-size: 12px;
			color: var(--color-text-muted);
		}

		/* phone:true — отдельная строка под именем; на всю ширину между переключателем и ⋮. */
		:global(tbody tr) .col-phone {
			grid-column: 2 / 4;
			min-width: 0;
			overflow: hidden;
			text-overflow: ellipsis;
			white-space: nowrap;
			font-size: 12px;
			color: var(--color-text-muted);
		}
	}
</style>
