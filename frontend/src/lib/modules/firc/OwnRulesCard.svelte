<!-- Свои сайты и адреса: порядок, выключатели и что из этого не действует. -->
<script lang="ts">
	import { draggable, droppable, dropPlace, type Edge } from '$lib/dnd';
	import { Button, RowMenu, RowMenuItem, Toggle } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import CardRow from '$lib/components/routing/CardRow.svelte';
	import DragHandle from '$lib/components/routing/DragHandle.svelte';
	import { withoutUrls } from './errors';
	import { ownNote } from './groupRows';
	import type { GroupEdit } from './groupsApi';
	import type { Group, Rule } from './groupTypes';
	import type { Overlap } from './overlap';
	import PageCard from '$lib/components/routing/PageCard.svelte';
	import RuleDrawer from './RuleDrawer.svelte';
	import { isKnown, ruleNote } from './ruleWords';

	interface Props {
		/** С правками. */
		group: Group;
		overlaps: Map<string, Overlap>;
		/** Выключатели, которые пишутся. */
		toggling: ReadonlySet<string>;
		/** В группе есть обход без сервера: способ можно закрепить. */
		desync: boolean;
		readonly: boolean;
		problem?: string;
		onedit: (change: GroupEdit) => void;
		ontoggle: (rule: string, on: boolean) => void;
		onadd: () => void;
	}

	let { group, overlaps, toggling, desync, readonly, problem, onedit, ontoggle, onadd }: Props = $props();

	/** Правил бывают тысячи: разом браузер их не потянет. */
	const PAGE = 100;
	let shown = $state(PAGE);
	let opened = $state.raw<Rule | null>(null);
	/** Куда встала переставленная строка — для диктора. */
	let moved = $state.raw<{ n: number; of: number } | null>(null);

	const scope = $props.id();
	const rules = $derived(group.rules ?? []);
	const movable = $derived(!readonly && rules.length > 1);

	/** Длиннее — открываем свёрнутой: под ней ещё карточки. */
	const LONG = 10;
	// svelte-ignore state_referenced_locally
	let open = $state(rules.length <= LONG);
	const fold = $derived(rules.length ? { open, brief: ownNote(group, rules.length), ontoggle: () => (open = !open) } : undefined);

	function add() {
		// Добавленное должно быть видно.
		open = true;
		onadd();
	}

	function overlapText(rule: Rule): string | undefined {
		const o = overlaps.get(rule.id);
		if (!o || !rule.enable) return undefined;
		if (o.group === group.id) return m.m_firc_overlap_same();
		return (o.partly ? m.m_firc_overlap_partly : m.m_firc_overlap_group)({ name: o.name || m.m_firc_group_unnamed() });
	}

	function move(from: number, to: number) {
		onedit({ rules: rules.toSpliced(from, 1).toSpliced(to, 0, rules[from]) });
		moved = { n: to + 1, of: rules.length };
	}

	function drop(source: string, target: unknown, edge: Edge) {
		const place = dropPlace(rules.map((r) => r.id), source, target, edge);
		if (place) move(place.from, place.to);
	}

	const remove = (rule: Rule) => onedit({ rules: rules.filter((r) => r.id !== rule.id) });
</script>

{#snippet handle()}
	<DragHandle />
{/snippet}

<PageCard id="rules" title={m.m_firc_card_rules()} {problem} {fold}>
	{#snippet actions()}
		{#if !readonly}<Button size="md" onclick={add}>{m.common_add()}</Button>{/if}
	{/snippet}
	{#each rules.slice(0, shown) as rule, i (rule.id)}
		<div
			class="rule"
			use:draggable={{ data: rule.id, scope, handle: '.handle', chip: () => ({ grip: true, parts: [rule.rule] }), onDrop: drop }}
			use:droppable={{ data: rule.id, scope, canDrop: (source) => source !== rule.id }}
		>
			<CardRow
				title={rule.rule}
				note={ruleNote(rule)}
				warn={overlapText(rule)}
				bad={rule.strategyError ? m.m_firc_rule_way_broken({ reason: withoutUrls(rule.strategyError) }) : undefined}
				off={!rule.enable}
				onopen={readonly || !isKnown(rule.type) ? undefined : () => (opened = rule)}
				lead={movable ? handle : undefined}
			>
				<Toggle
					size="sm"
					spinner="overlay"
					controlled
					checked={rule.enable}
					loading={toggling.has(rule.id)}
					disabled={readonly || toggling.has(rule.id)}
					ariaLabel={m.m_firc_rule_toggle({ rule: rule.rule })}
					onchange={(on) => ontoggle(rule.id, on)}
				/>
				{#if !readonly}
					<RowMenu ariaLabel={m.m_firc_rule_actions({ rule: rule.rule })}>
						{#snippet menu(close: () => void)}
							{#if isKnown(rule.type)}
								<RowMenuItem {close} onclick={() => (opened = rule)}>{m.common_edit()}</RowMenuItem>
							{/if}
							<!-- Клавиатуре и диктору порядок меняют пункты меню. -->
							{#if movable}
								<RowMenuItem {close} disabled={i === 0} onclick={() => move(i, i - 1)}>{m.m_firc_rule_up()}</RowMenuItem>
								<RowMenuItem {close} disabled={i === rules.length - 1} onclick={() => move(i, i + 1)}>{m.m_firc_rule_down()}</RowMenuItem>
							{/if}
							<RowMenuItem {close} danger divider onclick={() => remove(rule)}>{m.common_delete()}</RowMenuItem>
						{/snippet}
					</RowMenu>
				{/if}
			</CardRow>
		</div>
	{:else}
		<p class="kv-muted">{m.m_firc_rules_none()}</p>
	{/each}
	{#if rules.length > shown}
		<div class="kv-actions"><Button size="md" onclick={() => (shown += PAGE)}>{m.common_show_more()}</Button></div>
	{/if}
	<p class="sr-only" aria-live="polite">{moved ? m.m_firc_rule_moved(moved) : ''}</p>
</PageCard>

{#if opened}
	<RuleDrawer
		rule={opened}
		{group}
		{desync}
		onclose={() => (opened = null)}
		ondone={(next) => {
			onedit({ rules: rules.map((r) => (r.id === next.id ? next : r)) });
			opened = null;
		}}
		ondelete={() => {
			remove(opened!);
			opened = null;
		}}
	/>
{/if}

<style>
	/* Захват — на всю высоту строки, вместе с её отступами. */
	:global([data-card='rules'] .handle) {
		align-self: stretch;
		width: 14px;
		margin-block: -9px;
	}
</style>
