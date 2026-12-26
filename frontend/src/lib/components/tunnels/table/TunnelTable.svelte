<script lang="ts">
	import type { Snippet } from 'svelte';
	import { ChevronDown, ChevronRight, Copy, Eye, EyeOff, Lock } from 'lucide-svelte';
	import { m } from '$lib/i18n';
	import { glueUnits } from '$lib/utils/format';
	import { copyToClipboard } from '$lib/utils/clipboard';
	import { notifications } from '$lib/stores/notifications';
	import { Toggle, TableSortHeader, RowMenu, Badge, PingButton } from '$lib/components/ui';
	import WarpAutopilotBadge from '../WarpAutopilotBadge.svelte';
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
	async function copyValue(value: string): Promise<void> {
		if (await copyToClipboard(value)) notifications.success(m.common_copied());
		else notifications.error(m.tunnels_copy_failed());
	}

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
			<tr class:row-open={row.expand?.open && expansion} class:has-ping={hasPing}>
				<td class="col-toggle">
					{#if row.toggle}
						<span title={row.toggle.title}>
							<Toggle
								size="sm"
								checked={row.toggle.checked}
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
							aria-controls={row.expand.open ? `${uid}-${row.key}` : undefined}
							onclick={row.expand.ontoggle}
						>
							{#if row.expand.open}
								<ChevronDown size={14} aria-hidden="true" />
							{:else}
								<ChevronRight size={14} aria-hidden="true" />
							{/if}
						</button>
					{/if}
					{#if row.locked}
						<span class="lock" title={m.tunnels_lock_on_toast()}><Lock size={13} aria-hidden="true" /></span>
					{/if}
					{#if row.activity}
						{@const label = row.activity === 'online' ? m.tunnels_activity_online() : m.tunnels_activity_offline()}
						<span class="activity activity-{row.activity}" role="img" aria-label={label} title={label}></span>
					{/if}
					{#if row.href}
						<a class="name-link" href={row.href}>{row.name}</a>
					{:else if row.onopen}
						<button type="button" class="name-link" onclick={row.onopen}>{row.name}</button>
					{:else}
						<span class="name-text">{row.name}</span>
					{/if}
					{#if row.copy}
						{@const value = row.copy}
						<button
							type="button"
							class="copy-btn hit-area"
							aria-label="{m.common_copy()}: {row.name}"
							title={m.common_copy()}
							onclick={() => copyValue(value)}
						>
							<Copy size={12} aria-hidden="true" />
						</button>
					{/if}
					{#if row.notDefaultRoute}
						<span class="name-badge">
							<Badge variant="muted" size="xs" title={m.tunnels_default_route_badge_title()}>{m.tunnels_default_route_badge()}</Badge>
						</span>
					{/if}
					{#if row.warpAutopilot}
						<span class="name-badge"><WarpAutopilotBadge autopilot={row.warpAutopilot} /></span>
					{/if}
				</td>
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
						<td class="col-state row-line1" title={row.state?.title ?? row.state?.label}>
							{#if row.state}<span class="state tone-{row.state.tone}">{glueUnits(row.state.label)}</span>{#if row.state.sub}<span class="sub sub-line"><span class="sub-dot">{' '}·{'\u00a0'}</span>{glueUnits(row.state.sub)}</span>{/if}{/if}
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
						<td class="col-traffic row-line2">
							{#each glueUnits(row.traffic ?? '').split(' ') as part, i (i)}{#if i}{' '}{/if}<span class="rate-part">{part}</span>{/each}
						</td>
					{/if}
				{/each}
				<td class="col-menu">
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
				<tr class="row-expansion" id="{uid}-{row.key}">
					<td colspan={columns.length + 3}>{@render expansion(row)}</td>
				</tr>
			{/if}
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

	.name-text {
		font-weight: 500;
	}

	/* Отступ до значка — у имени: значок, ушедший на свою строку, стоит вровень с именем. */
	.name-link:not(:last-child),
	.name-text:not(:last-child) {
		margin-right: 6px;
	}

	.name-badge {
		vertical-align: middle;
	}

	.lock {
		display: inline-flex;
		margin-right: 4px;
		vertical-align: middle;
		color: var(--color-warning);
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

	tr.row-open td {
		border-bottom: 0;
	}

	.row-expansion td {
		background: var(--color-bg-secondary);
	}

	td.col-server {
		font-family: var(--font-mono);
	}

	.sub {
		color: var(--color-text-muted);
	}

	/* В таблице второстепенная часть — своей строкой; точка нужна только в строку на телефоне. */
	.sub-line {
		display: block;
	}

	.sub-dot {
		display: none;
	}

	.col-ping {
		white-space: nowrap;
	}

	.eye,
	.copy-btn {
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

	.activity {
		display: inline-block;
		width: 8px;
		height: 8px;
		margin-right: 6px;
		border-radius: 50%;
		vertical-align: middle;
		background: var(--color-text-muted);
	}

	.activity-online {
		background: var(--color-success);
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

		th,
		td {
			padding-inline: 6px;
		}
	}

	/* Узкое место (телефон, планшет, окно 1024 рядом с меню): строка = [переключатель | две линии | ⋮]. */
	@container (max-width: 760px) {
		thead,
		.col-server:not(.col-phone),
		.col-node:not(.col-phone),
		.col-text:not(.col-phone) {
			display: none;
		}

		tbody tr {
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

		td {
			padding: 0;
			border: 0;
		}

		tbody tr.row-open {
			border-bottom: 0;
		}

		tbody tr.row-expansion {
			display: block;
			padding: 8px 12px;
		}

		tbody tr.row-expansion td {
			display: block;
			width: 100%;
		}

		.sub-line,
		.sub-dot {
			display: inline;
		}

		.sub-line.wide-only {
			display: none;
		}

		tbody tr .col-toggle {
			grid-area: toggle;
		}

		/* Имя сжимается с многоточием, точка, замок и кнопка копирования сохраняют размер. */
		tbody tr .col-name {
			grid-area: name;
			display: flex;
			align-items: center;
			min-width: 0;
			/* По вертикали не режем: зона нажатия кнопки копирования выше строки. */
			overflow: clip visible;
			white-space: nowrap;
		}

		.activity {
			flex: none;
		}

		.copy-btn {
			flex: none;
		}

		.name-link,
		.name-text {
			min-width: 0;
			max-width: 100%;
			overflow: hidden;
			text-overflow: ellipsis;
			white-space: nowrap;
			vertical-align: middle;
		}

		tbody tr .col-state {
			grid-area: state;
			min-width: 0;
			overflow-wrap: anywhere;
			font-size: 13px;
		}

		/* Колонка «Пинг» есть — состояние уступает ей место справа. */
		tbody tr.has-ping .col-state {
			grid-column: 2;
		}

		tbody tr .col-ping {
			grid-row: 2;
			grid-column: 3;
			justify-self: end;
		}

		tbody tr .col-type {
			grid-area: type;
			min-width: 0;
			overflow-wrap: anywhere;
			font-size: 12px;
			color: var(--color-text-muted);
		}

		tbody tr .col-traffic {
			grid-area: traffic;
			/* Значения неразрывны (.rate-part) — перенос только между ↓ и ↑. */
			font-size: 12px;
			color: var(--color-text-muted);
		}

		tbody tr .col-menu {
			grid-area: menu;
		}

		/* phone:true — отдельная строка под именем; на всю ширину между переключателем и ⋮. */
		tbody tr .col-phone {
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
