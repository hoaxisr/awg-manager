<script lang="ts">
	// Правила «что → куда»: порядок — стрелками, последней строкой — «Всё остальное».
	import { onMount, tick } from 'svelte';
	import { ArrowDown, ArrowUp } from 'lucide-svelte';
	import { m } from '$lib/i18n';
	import { Button, IconButton, StatusDot } from '$lib/components/ui';
	import type { CoreTunnel, ShoesState, Target } from './api';
	import { unroutedText } from './errors';
	import type { Draft } from './model';
	import TargetSelect from './TargetSelect.svelte';
	import type { RuleRow, TargetView, TunnelView } from './view';

	interface Props {
		draft: Draft;
		rows: RuleRow[];
		fallback: TargetView;
		state: ShoesState | null;
		tunnels: CoreTunnel[] | null;
		/** Движок отвечает: точки и «сейчас …» — о том, что есть, а не о прошлом. */
		live: boolean;
		/** Строка черновика → её адреса, которые идут мимо туннеля. */
		unrouted: Map<number, ShoesState['unrouted']>;
		listTitle: (tag: string) => string;
		/** Отказ сохранения: `row` — строка правила, `null` — «Всё остальное». */
		error?: { row: number | null; text: string } | null;
		/** Вернулись из правила: фокус — на его строке, `new` — на «Добавить правило». */
		focus?: number | 'new' | null;
		onmove: (i: number, by: -1 | 1) => void;
		onopen: (i: number | 'new') => void;
		onfallback: (t: Target) => void;
	}

	let {
		draft,
		rows,
		fallback,
		state: s,
		tunnels,
		live,
		unrouted,
		listTitle,
		error = null,
		focus = null,
		onmove,
		onopen,
		onfallback,
	}: Props = $props();

	let root = $state<HTMLDivElement>();
	let body = $state<HTMLTableSectionElement>();
	onMount(() => {
		if (focus === null) return;
		// Последнее удалили — фокус на том, что теперь последнее.
		const links = body?.querySelectorAll<HTMLElement>('.what .kv-link') ?? [];
		const link = focus === 'new' ? null : links[Math.min(focus, links.length - 1)];
		(link ?? root?.querySelector<HTMLElement>('.empty button, .add button'))?.focus();
	});
	let moved = $state.raw<{ rule: number; of: number } | null>(null);

	/** Фокус едет вместе со строкой; стрелка у края недоступна — остаётся соседняя. */
	async function move(i: number, by: -1 | 1) {
		const rule = draft.model.rules[i];
		onmove(i, by);
		await tick();
		// Вернули порядок как был — и на экране уже чужая модель: этого правила здесь нет.
		if (draft.model.rules[i + by] !== rule) return;
		const [up, down] = body?.rows[i + by].querySelectorAll<HTMLButtonElement>('.move button') ?? [];
		const [same, other] = by < 0 ? [up, down] : [down, up];
		(same.disabled ? other : same).focus();
		moved = { rule: i + by + 1, of: rows.length };
	}

	function what(row: RuleRow): string {
		const names = row.what.map((name) => m.m_shoes_quoted({ name })).join(', ');
		switch (row.whatKind) {
			case 'lists':
				return m.m_shoes_rule_lists({ count: row.what.length, names });
			case 'none':
				return row.marks.includes('quic') ? m.m_shoes_rule_all_quic() : m.m_shoes_rule_no_sites();
			default:
				return row.what.join(', ');
		}
	}

	const REST = {
		sites: m.m_shoes_rest_sites,
		lists: m.m_shoes_rest_lists,
		nets: m.m_shoes_rest_nets,
		more: m.m_shoes_rest_more,
	};

	function small(row: RuleRow): string {
		const parts: string[] = [];
		if (row.rest === 'listContent') parts.push(m.m_shoes_rest_list_content());
		else if (row.rest !== 'none') parts.push(REST[row.rest]({ count: row.restCount }));
		if (row.marks.includes('quic') && row.whatKind !== 'none') parts.push(m.m_shoes_mark_quic());
		if (row.marks.includes('sources')) parts.push(m.m_shoes_mark_sources());
		return parts.join(' · ');
	}

	const LABELS = { direct: m.m_shoes_target_direct, block: m.m_shoes_target_block, none: m.m_shoes_target_none };

	function targetText(t: TargetView): string {
		if (t.kind === 'group') return t.title;
		return t.kind === 'tunnel' ? t.name : LABELS[t.kind]();
	}

	const ms = (t: TunnelView) => (t.delayMs === null ? '' : m.m_shoes_delay({ ms: t.delayMs }));

	/** О туннеле, через который правило идёт сейчас. */
	const current = (t: TargetView) => (t.kind === 'group' ? (t.live ? t.now : null) : t.kind === 'tunnel' ? t : null);

	function targetNote(t: TargetView): string {
		const now = current(t);
		if (!now) return '';
		if (t.kind === 'group') {
			const name = m.m_shoes_target_now({ name: now.name });
			const note = now.use === 'stopped' ? m.m_shoes_tunnel_stopped() : now.use === 'deleted' ? m.m_shoes_tunnel_deleted() : ms(now);
			return note ? `${name}, ${note}` : name;
		}
		if (now.use === 'stopped') return live ? m.m_shoes_tunnel_stopped_sites() : m.m_shoes_tunnel_stopped();
		return now.use === 'deleted' ? m.m_shoes_tunnel_deleted() : live ? ms(now) : '';
	}

	function emptyText(): string {
		if (fallback.kind === 'direct') return m.m_shoes_rules_empty();
		if (fallback.kind === 'block') return m.m_shoes_rules_empty_blocked();
		return m.m_shoes_rules_empty_via({ name: targetText(fallback) });
	}
</script>

{#snippet dot(t: TargetView)}
	{@const now = current(t)}
	{#if live && now && now.use !== 'unknown'}
		<span class="dot"><StatusDot variant={now.use === 'ok' ? 'success' : 'error'} /></span>
	{/if}
{/snippet}

<div bind:this={root}>
	{#if rows.length === 0}
		<div class="kv-plate empty">
			<b>{emptyText()}</b>
			<Button size="md" variant="primary" onclick={() => onopen('new')}>{m.m_shoes_rule_add()}</Button>
		</div>
	{/if}
	<!-- «Всё остальное» меняется и без правил: иначе весь трафик нельзя ни пустить в туннель, ни вернуть. -->
	<table class="kv-table">
		<thead>
			<tr>
				<th></th>
				<th>{m.m_shoes_col_what()}</th>
				<th>{m.m_shoes_col_where()}</th>
				<th></th>
			</tr>
		</thead>
		<tbody bind:this={body}>
			{#each rows as row, i (draft.model.rules[i])}
				{@const note = targetNote(row.target)}
				{@const missed = unrouted.get(i)}
				<tr>
					<td class="n">{i + 1}</td>
					<td class="what">
						<button type="button" class="kv-link" onclick={() => onopen(i)}>{what(row)}</button>
						{#if small(row)}<small>{small(row)}</small>{/if}
						{#if error?.row === i}<small class="bad">{error.text}</small>{/if}
						{#if missed}
							<details>
								<summary>{m.m_shoes_unrouted_some()}</summary>
								<ul>
									{#each missed as u, n (n)}
										<li>
											{#if u.ruleSet !== null}{m.m_shoes_rule_lists({ count: 1, names: m.m_shoes_quoted({ name: listTitle(u.ruleSet) }) })}:{/if}
											{u.ranges.join(', ')}
											{#if u.count > u.ranges.length}{m.m_shoes_and_more({ count: u.count - u.ranges.length })}{/if}
											— {unroutedText(u)}
										</li>
									{/each}
								</ul>
							</details>
						{/if}
					</td>
					<td class="where">
						<span class="phone">{m.m_shoes_col_where()}:</span>
						{@render dot(row.target)}{targetText(row.target)}
						{#if note}<small>{note}</small>{/if}
					</td>
					<td class="move">
						<IconButton size="md" ariaLabel={m.m_shoes_rule_up({ rule: i + 1 })} disabled={i === 0} onclick={() => move(i, -1)}>
							<ArrowUp aria-hidden="true" />
						</IconButton>
						<IconButton
							size="md"
							ariaLabel={m.m_shoes_rule_down({ rule: i + 1 })}
							disabled={i === rows.length - 1}
							onclick={() => move(i, 1)}
						>
							<ArrowDown aria-hidden="true" />
						</IconButton>
					</td>
				</tr>
			{/each}
			<tr class="last">
				<td class="n"></td>
				<td class="what">{m.m_shoes_rule_rest()}</td>
				<td class="where" colspan="2">
					<div class="fallback">
						{@render dot(fallback)}
						<TargetSelect
							plain
							ariaLabel={m.m_shoes_rule_rest()}
							target={draft.model.fallback}
							model={draft.model}
							state={s}
							{tunnels}
							error={error && error.row === null ? error.text : undefined}
							onchange={onfallback}
						/>
					</div>
					{#if targetNote(fallback)}<small>{targetNote(fallback)}</small>{/if}
				</td>
			</tr>
		</tbody>
	</table>
	{#if rows.length > 0}
		<div class="kv-actions add">
			<Button size="md" onclick={() => onopen('new')}>{m.m_shoes_rule_add()}</Button>
		</div>
	{/if}
</div>
<p class="sr-only" aria-live="polite">{moved ? m.m_shoes_rule_moved(moved) : ''}</p>

<style>
	.empty {
		margin-bottom: 14px;
		border: 1px solid var(--color-border);
		border-radius: 4px;
		align-items: center;
		gap: 14px;
		padding: 26px 20px;
		text-align: center;
	}

	.empty b {
		font-weight: 400;
	}

	.n {
		width: 1%;
		color: var(--color-text-muted);
	}

	.what {
		width: 42%;
		overflow-wrap: anywhere;
	}

	.what .kv-link {
		text-align: left;
	}

	.where {
		overflow-wrap: anywhere;
	}

	.move {
		width: 1%;
		white-space: nowrap;
	}

	.dot {
		margin-right: 8px;
	}

	small {
		display: block;
		margin-top: 2px;
		font-size: 13px;
		color: var(--color-text-muted);
	}

	small.bad {
		color: var(--color-error);
	}

	details {
		margin-top: 4px;
		font-size: 13px;
	}

	summary {
		width: fit-content;
		color: var(--color-warning);
		cursor: pointer;
	}

	ul {
		margin: 4px 0 0;
		padding-left: 18px;
		list-style: disc;
		color: var(--color-text-secondary);
	}

	.last td {
		background: var(--color-bg-tertiary);
	}

	.fallback {
		display: flex;
		align-items: center;
		max-width: 320px;
	}

	/* Длинное имя сокращается, а не раздвигает строку. */
	.fallback > :global(.field) {
		min-width: 0;
	}

	.add {
		margin-top: 20px;
	}

	.phone {
		display: none;
	}

	/* Телефон: строка — блоком, стрелки справа. */
	@media (max-width: 760px) {
		.kv-table tbody tr {
			grid-template: 'what move' auto 'where move' auto / minmax(0, 1fr) auto;
			align-items: start;
			padding: 12px 0;
		}

		.n {
			display: none;
		}

		.what {
			grid-area: what;
			width: auto;
		}

		.where {
			grid-area: where;
		}

		.move {
			grid-area: move;
			width: auto;
		}

		.last td {
			background: none;
		}

		.add :global(.btn) {
			flex: 1 1 auto;
		}

		/* Заголовков столбцов здесь нет: подпись — только для скринридера. */
		.phone {
			display: block;
			position: absolute;
			width: 1px;
			height: 1px;
			overflow: hidden;
			clip-path: inset(50%);
		}
	}
</style>
