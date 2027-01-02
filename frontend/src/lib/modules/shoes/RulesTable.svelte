<script lang="ts">
	// Правила «что → куда»; последней строкой — «Всё остальное». Выбирают его только для устройств политик доступа: остальное идёт как обычно.
	import { onMount } from 'svelte';
	import { m } from '$lib/i18n';
	import { Button } from '$lib/components/ui';
	import { COMMON_ICON } from '$lib/components/ui/entityIcons';
	import type { RouteRow, RouteWords } from '$lib/components/routing/routeRows';
	import RouteTable from '$lib/components/routing/RouteTable.svelte';
	import SectionBar from '$lib/components/routing/SectionBar.svelte';
	import type { Rule, ShoesState } from './api';
	import type { Draft, Spot } from './model';
	import { autolistGone, ruleContent, targetNote, targetNow, targetText, whatNote, whatText } from './ruleWords';
	import Unrouted from './Unrouted.svelte';
	import type { RuleRow, TargetView } from './view';
	import { USE_DOTS } from './words';

	interface Props {
		draft: Draft;
		rows: RuleRow[];
		/** Движок отвечает: точки и «сейчас …» — о том, что есть, а не о прошлом. */
		live: boolean;
		/** Строка черновика → её адреса, которые идут мимо туннеля. */
		unrouted: Map<number, ShoesState['unrouted']>;
		listTitle: (tag: string) => string;
		/** Отказ сохранения строки правила. */
		error?: { index: Spot; text: string } | null;
		/** Вернулись из правила: фокус — на его строке, `new` — на «Добавить правило». */
		focus?: Spot | 'new' | null;
		/** Направление «Всего остального» у устройств политик; `null` — переключатель выключен. */
		rest?: TargetView | null;
		/** `to` — новое место правила. */
		onmove: (i: number, to: number) => void;
		onopen: (i: Spot | 'new') => void;
	}

	let {
		draft,
		rows,
		live,
		unrouted,
		listTitle,
		error = null,
		focus = null,
		rest = null,
		onmove,
		onopen,
	}: Props = $props();

	let root = $state<HTMLDivElement>();
	onMount(() => {
		if (focus === null) return;
		// Последнее удалили — фокус на том, что теперь последнее.
		const links = root?.querySelectorAll<HTMLElement>('tr:not(.rest) .what .kv-link') ?? [];
		const link =
			focus === 'rest' ? root?.querySelector<HTMLElement>('.rest .kv-link') : focus === 'new' ? null : links[Math.min(focus, links.length - 1)];
		(link ?? root?.querySelector<HTMLElement>('.empty button, [data-add] button'))?.focus();
	});

	const words = $derived<RouteWords>({
		what: m.m_shoes_col_what(),
		where: m.m_shoes_col_where(),
		up: (rule) => m.m_shoes_rule_up({ rule }),
		down: (rule) => m.m_shoes_rule_down({ rule }),
		moved: ({ at, of }) => m.m_shoes_rule_moved({ rule: at, of }),
	});

	/** Точка у туннеля; у группы на её месте значок, и точка — только о неполадке. */
	function dotOf(t: TargetView) {
		const now = live ? targetNow(t) : null;
		const variant = now ? USE_DOTS[now.use] : undefined;
		return t.kind === 'group' && variant === 'success' ? undefined : variant;
	}

	const placeOf = (t: TargetView) => ({
		icon: t.kind === 'group' ? (t.icon ?? COMMON_ICON) : undefined,
		dot: dotOf(t),
		note: targetNote(t, live),
	});

	const indexOf = (rule: Rule) => draft.model.rules.indexOf(rule);
	/** Есть куда вести: компонент на месте и правило сохранено. */
	const listed = $derived(rows.some((row) => row.autolist?.absent === false));
	const lines = $derived(
		rows.map((row, i): RouteRow<Rule> => ({
			key: draft.model.rules[i],
			icons: row.icons,
			title: draft.model.rules[i].title ?? whatText(row),
			note: draft.model.rules[i].title ? ruleContent(row) : whatNote(row),
			bad: error?.index === i ? error.text : autolistGone(row),
			target: { ...placeOf(row.target), title: targetText(row.target) },
		})),
	);

	const restLine = $derived({
		icons: ['globe'],
		title: m.m_shoes_rule_rest(),
		bad: error?.index === 'rest' ? error.text : undefined,
		...(rest
			? { note: m.m_shoes_rule_rest_policy(), text: targetText(rest), target: placeOf(rest), onopen: () => onopen('rest') }
			: { text: m.m_shoes_rule_rest_usual() }),
	});
</script>

{#snippet missing(line: RouteRow<Rule>)}
	{@const missed = unrouted.get(indexOf(line.key))}
	{#if line.key.autolist && listed}<a class="kv-link" href="/autolist">{m.m_shoes_autolist_open()}</a>{/if}
	{#if missed}<Unrouted {missed} {listTitle} />{/if}
{/snippet}

<div bind:this={root}>
	<SectionBar text={m.m_shoes_rules_desc()}>
		{#if rows.length > 0}
			<Button size="md" variant="primary" onclick={() => onopen('new')}>{m.m_shoes_rule_add()}</Button>
		{/if}
	</SectionBar>
	{#if rows.length === 0}
		<div class="kv-plate empty">
			<b>{m.m_shoes_rules_empty()}</b>
			<Button size="md" variant="primary" onclick={() => onopen('new')}>{m.m_shoes_rule_add()}</Button>
		</div>
	{/if}
	<RouteTable
		rows={lines}
		{words}
		onopen={(rule) => onopen(indexOf(rule))}
		onmove={(rule, to) => onmove(indexOf(rule), to)}
		extra={missing}
		rest={restLine}
	/>
</div>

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
</style>
