<script lang="ts">
	// Правила «что → куда»: порядок — стрелками, последней строкой — «Всё остальное».
	import { onMount, tick } from 'svelte';
	import { m } from '$lib/i18n';
	import { Button, StatusDot } from '$lib/components/ui';
	import EntityIcon from '$lib/components/ui/EntityIcon.svelte';
	import IconStack from '$lib/components/routing/IconStack.svelte';
	import MoveButtons, { focusMoved } from '$lib/components/routing/MoveButtons.svelte';
	import SectionBar from '$lib/components/routing/SectionBar.svelte';
	import type { CoreTunnel, ShoesState, Target } from './api';
	import type { Draft } from './model';
	import { emptyText, targetNote, targetNow, targetText, whatNote, whatText } from './ruleWords';
	import TargetSelect from './TargetSelect.svelte';
	import Unrouted from './Unrouted.svelte';
	import type { RuleRow, TargetView } from './view';
	import { USE_DOTS } from './words';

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
	onMount(() => {
		if (focus === null) return;
		// Последнее удалили — фокус на том, что теперь последнее.
		const links = root?.querySelectorAll<HTMLElement>('.what .kv-link') ?? [];
		const link = focus === 'new' ? null : links[Math.min(focus, links.length - 1)];
		(link ?? root?.querySelector<HTMLElement>('.empty button, [data-add] button'))?.focus();
	});
	let moved = $state.raw<{ rule: number; of: number } | null>(null);

	async function move(i: number, by: -1 | 1) {
		const rule = draft.model.rules[i];
		onmove(i, by);
		await tick();
		// Вернули порядок как был — и на экране уже чужая модель: этого правила здесь нет.
		if (draft.model.rules[i + by] !== rule) return;
		focusMoved(root?.querySelectorAll('tbody tr')[i + by], by);
		moved = { rule: i + by + 1, of: rows.length };
	}

	/** Точка у туннеля; у группы на её месте значок, и точка — только о неполадке. */
	function dotOf(t: TargetView) {
		const now = live ? targetNow(t) : null;
		const variant = now ? USE_DOTS[now.use] : undefined;
		return t.kind === 'group' && variant === 'success' ? undefined : variant;
	}
</script>

{#snippet icon(t: TargetView)}
	{@const variant = dotOf(t)}
	{#if t.kind === 'group'}<EntityIcon name={t.icon} size={28} />{/if}
	{#if variant}<span class="dot"><StatusDot {variant} /></span>{/if}
{/snippet}

<div bind:this={root}>
	<SectionBar text={m.m_shoes_rules_desc()}>
		{#if rows.length > 0}
			<Button size="md" variant="primary" onclick={() => onopen('new')}>{m.m_shoes_rule_add()}</Button>
		{/if}
	</SectionBar>
	{#if rows.length === 0}
		<div class="kv-plate empty">
			<b>{emptyText(fallback)}</b>
			<Button size="md" variant="primary" onclick={() => onopen('new')}>{m.m_shoes_rule_add()}</Button>
		</div>
	{/if}
	<!-- «Всё остальное» меняется и без правил: иначе весь трафик нельзя ни пустить в туннель, ни вернуть. -->
	<table class="kv-table">
		<thead class="sr-only">
			<tr><th></th><th>{m.m_shoes_col_what()}</th><th>{m.m_shoes_col_where()}</th><th></th></tr>
		</thead>
		<tbody>
			{#each rows as row, i (draft.model.rules[i])}
				{@const note = targetNote(row.target, live)}
				{@const missed = unrouted.get(i)}
				<tr>
					<td class="n">{i + 1}</td>
					<td class="what">
						<div class="cell">
							<IconStack names={row.icons} />
							<div class="text">
								<Button variant="link" onclick={() => onopen(i)}>{whatText(row)}</Button>
								{#if whatNote(row)}<small>{whatNote(row)}</small>{/if}
								{#if error?.row === i}<small class="bad">{error.text}</small>{/if}
								{#if missed}<Unrouted {missed} {listTitle} />{/if}
							</div>
						</div>
					</td>
					<td class="where">
						<div class="cell">
							<span class="arrow" aria-hidden="true">→</span>
							{@render icon(row.target)}
							<div class="text">
								<span class="sr-only">{m.m_shoes_col_where()}:</span>
								{targetText(row.target)}
								{#if note}<small>{note}</small>{/if}
							</div>
						</div>
					</td>
					<td class="order">
						<MoveButtons
							up={m.m_shoes_rule_up({ rule: i + 1 })}
							down={m.m_shoes_rule_down({ rule: i + 1 })}
							first={i === 0}
							last={i === rows.length - 1}
							onmove={(by) => move(i, by)}
						/>
					</td>
				</tr>
			{/each}
			<tr class="last">
				<td class="n"></td>
				<td class="what"><div class="cell"><IconStack names={['globe']} />{m.m_shoes_rule_rest()}</div></td>
				<td class="where" colspan="2">
					<div class="cell">
						<span class="arrow" aria-hidden="true">→</span>
						{@render icon(fallback)}
						<div class="text">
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
							{#if targetNote(fallback, live)}<small>{targetNote(fallback, live)}</small>{/if}
						</div>
					</div>
				</td>
			</tr>
		</tbody>
	</table>
</div>
<p class="sr-only" aria-live="polite">{moved ? m.m_shoes_rule_moved(moved) : ''}</p>

<style>
	.empty {
		margin-bottom: 14px;
		border: 1px solid var(--color-border);
		border-radius: var(--radius-sm);
		align-items: center;
		gap: 14px;
		padding: 26px 20px;
		text-align: center;
	}

	.empty b {
		font-weight: 400;
	}

	.kv-table {
		margin-top: 0;
		border-top: 1px solid var(--color-border);
	}

	.kv-table td {
		padding: 8px 12px;
		overflow-wrap: anywhere;
	}

	.cell {
		display: flex;
		align-items: center;
		gap: 12px;
	}

	.text {
		flex: 1;
		min-width: 0;
	}

	.text :global(.kv-link) {
		text-align: left;
	}

	small {
		display: block;
		font-size: 13px;
		color: var(--color-text-muted);
	}

	small.bad {
		color: var(--color-error);
	}

	.n {
		width: 1%;
		color: var(--color-text-muted);
	}

	.what {
		width: 52%;
	}

	.arrow {
		color: var(--color-text-muted);
	}

	.dot {
		display: inline-flex;
		flex: none;
		justify-content: center;
		width: 28px;
	}

	/* Рядом со значком группы место уже есть. */
	:global(.tile) + .dot {
		width: auto;
	}

	.order {
		width: 1%;
	}

	.last td {
		background: var(--color-bg-tertiary);
	}

	/* Телефон: строка — блоком, стрелки справа, «куда» — под названием. */
	@media (max-width: 760px) {
		.kv-table tr {
			grid-template: 'what move' auto 'where move' auto / minmax(0, 1fr) auto;
		}

		.kv-table td {
			padding: 0;
		}

		.n {
			display: none;
		}

		.what {
			grid-area: what;
			width: auto;
		}

		.kv-table .where {
			grid-area: where;
			padding-left: 40px;
		}

		.order {
			grid-area: move;
			width: auto;
		}

		.last td {
			background: none;
		}
	}
</style>
