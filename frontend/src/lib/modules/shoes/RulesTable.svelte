<script lang="ts">
	// Правила «что → куда»; последней строкой — «Всё остальное».
	import { onMount } from 'svelte';
	import { m } from '$lib/i18n';
	import { Button } from '$lib/components/ui';
	import { COMMON_ICON } from '$lib/components/ui/entityIcons';
	import type { RouteRow, RouteWords } from '$lib/components/routing/routeRows';
	import RouteTable from '$lib/components/routing/RouteTable.svelte';
	import SectionBar from '$lib/components/routing/SectionBar.svelte';
	import type { CoreTunnel, Rule, ShoesState, Target } from './api';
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
		/** `to` — новое место правила. */
		onmove: (i: number, to: number) => void;
		onopen: (i: number | 'new') => void;
		onfallback: (t: Target) => void;
		/** Новая группа для «Всего остального». */
		onnewgroup: () => void;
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
		onnewgroup,
	}: Props = $props();

	let root = $state<HTMLDivElement>();
	onMount(() => {
		if (focus === null) return;
		// Последнее удалили — фокус на том, что теперь последнее.
		const links = root?.querySelectorAll<HTMLElement>('.what .kv-link') ?? [];
		const link = focus === 'new' ? null : links[Math.min(focus, links.length - 1)];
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
	const lines = $derived(
		rows.map((row, i): RouteRow<Rule> => ({
			key: draft.model.rules[i],
			icons: row.icons,
			title: whatText(row),
			note: whatNote(row),
			bad: error?.row === i ? error.text : undefined,
			target: { ...placeOf(row.target), title: targetText(row.target) },
		})),
	);
</script>

{#snippet missing(line: RouteRow<Rule>)}
	{@const missed = unrouted.get(indexOf(line.key))}
	{#if missed}<Unrouted {missed} {listTitle} />{/if}
{/snippet}

{#snippet choice()}
	<TargetSelect
		plain
		ariaLabel={m.m_shoes_rule_rest()}
		target={draft.model.fallback}
		model={draft.model}
		state={s}
		{tunnels}
		error={error && error.row === null ? error.text : undefined}
		onchange={onfallback}
		{onnewgroup}
	/>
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
	<RouteTable
		rows={lines}
		{words}
		onopen={(rule) => onopen(indexOf(rule))}
		onmove={(rule, to) => onmove(indexOf(rule), to)}
		extra={missing}
		rest={{ icons: ['globe'], title: m.m_shoes_rule_rest(), target: placeOf(fallback), choice }}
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
