<!-- Куда направить: настоящие радиокнопки видом строк, «Напрямую» и «Заблокировать» — плитками. -->
<script lang="ts">
	import { ArrowRight, Check } from 'lucide-svelte';
	import { Button, Input, StatusDot } from '$lib/components/ui';
	import EntityIcon from '$lib/components/ui/EntityIcon.svelte';
	import { COMMON_ICON } from '$lib/components/ui/entityIcons';
	import { m } from '$lib/i18n';
	import type { CoreTunnel, Model, Nodes, ShoesState, Target } from '../api';
	import { proxyOf } from '../model';
	import { targetNote } from '../ruleWords';
	import { choiceName, targetChoices, targetKey, type Choice } from '../targets';
	import { ifaceNote, targetView, tunnelName, tunnelUse, tunnelView } from '../view';
	import { delayText, USE_DOTS, useNote } from '../words';

	interface Props {
		target: Target;
		model: Model;
		state: ShoesState | null;
		nodes: Nodes | null;
		tunnels: CoreTunnel[] | null;
		/** Заголовок, которым назван выбор. */
		labelledby: string;
		onchange: (t: Target) => void;
		onnewgroup: () => void;
	}

	let { target, model, state: s, nodes, tunnels, labelledby, onchange, onnewgroup }: Props = $props();

	/** С такого числа вариантов есть поиск. */
	const SEARCH_FROM = 10;
	const uid = $props.id();
	let search = $state('');

	const choices = $derived(targetChoices(model, tunnels, target));
	const current = $derived(targetKey(target));

	function viewOf(c: Choice) {
		const name = choiceName(c, model) ?? tunnelName(c.id, tunnels);
		if (c.kind === 'group') return { name, note: targetNote(targetView(c.target, model, s, nodes, tunnels), true), side: '' };
		if (c.kind === 'direct' || c.kind === 'block') return { name, note: '', side: '' };
		const view = tunnelView(c.id, s, nodes, tunnels);
		const answers = view.use === 'unknown' && view.delayMs !== null ? 'success' : undefined;
		return { name, note: ifaceNote(c.id, tunnels) ?? '', side: useNote(view.use, c.id) ?? delayText(view.delayMs), dot: USE_DOTS[view.use] ?? answers };
	}

	const tiles = $derived(choices.filter((c) => !c.section));
	const groups = m.m_shoes_target_groups();
	/** Разделы списком; «Группы» есть и пустыми — в них «Новая группа…». Поиск не прячет выбранное. */
	const sections = $derived.by(() => {
		const word = search.trim().toLowerCase();
		const by: [string, { choice: Choice; view: ReturnType<typeof viewOf> }[]][] = [[groups, []]];
		for (const choice of choices) {
			if (!choice.section) continue;
			const view = viewOf(choice);
			if (word && targetKey(choice.target) !== current && !view.name.toLowerCase().includes(word)) continue;
			if (by.at(-1)?.[0] !== choice.section) by.push([choice.section, []]);
			by.at(-1)![1].push({ choice, view });
		}
		return by;
	});

	const gone = $derived.by(() => {
		const c = choices.find((x) => targetKey(x.target) === current);
		return c !== undefined && proxyOf(c.id) !== null && tunnelUse(c.id, s, tunnels) === 'deleted';
	});
</script>

{#snippet option(c: Choice, view: ReturnType<typeof viewOf>, key: string)}
	{@const on = targetKey(c.target) === current}
	<label class="option" class:on>
		<input
			type="radio"
			name={uid}
			checked={on}
			aria-labelledby="{uid}-{key}"
			aria-describedby={[view.note && `${uid}-${key}-note`, view.side && `${uid}-${key}-side`].filter(Boolean).join(' ') || undefined}
			onchange={() => onchange(c.target)}
		/>
		{#if c.kind === 'tunnel' || c.kind === 'iface' || c.kind === 'proxy'}
			<span class="dot">{#if 'dot' in view && view.dot}<StatusDot variant={view.dot} />{/if}</span>
		{:else if c.kind === 'direct'}
			<span class="arrow" aria-hidden="true"><ArrowRight size={16} strokeWidth={1.75} /></span>
		{:else}
			<EntityIcon name={c.kind === 'block' ? 'ban' : (model.groups.find((g) => g.tag === c.id)?.icon ?? COMMON_ICON)} size={28} />
		{/if}
		<span class="name">
			<span id="{uid}-{key}">{view.name}</span>
			{#if view.note}<small id="{uid}-{key}-note">{view.note}</small>{/if}
		</span>
		{#if view.side}<small id="{uid}-{key}-side">{view.side}</small>{/if}
		{#if on}<span class="tick" aria-hidden="true"><Check size={16} /></span>{/if}
	</label>
{/snippet}

<div role="radiogroup" aria-labelledby={labelledby}>
	{#if choices.length >= SEARCH_FROM}
		<div class="search">
			<Input type="search" ariaLabel={m.m_shoes_rule_search()} placeholder={m.m_shoes_rule_search()} value={search} oninput={(v) => (search = v)} fullWidth />
		</div>
	{/if}
	<div class="tiles">
		{#each tiles as c, i (c.id)}{@render option(c, viewOf(c), `t${i}`)}{/each}
	</div>
	{#each sections as [title, found], i (title)}
		<h3>{title}</h3>
		{#each found as { choice, view }, j (choice.id)}{@render option(choice, view, `${i}-${j}`)}{/each}
		{#if title === groups}
			<!-- Действие, а не направление: не радиокнопка, и поиск его не прячет. -->
			<div class="add">
				<Button variant="link" onclick={onnewgroup}>{m.m_shoes_target_group_new()}</Button>
				<small>{m.m_shoes_target_group_new_note()}</small>
			</div>
		{/if}
	{/each}
	{#if search.trim() && sections.every(([, found]) => found.length === 0)}<p class="kv-muted">{m.common_nothing_found()}</p>{/if}
</div>
{#if gone}<p class="gone">{m.m_shoes_proxy_target_gone()}</p>{/if}

<style>
	.search {
		margin-bottom: 8px;
	}

	/* Не помещаются рядом — одна под другой: слова не рвутся. */
	.tiles {
		display: flex;
		flex-wrap: wrap;
		gap: 8px;
	}

	h3 {
		margin: 12px 0 4px;
		font-size: 12px;
		font-weight: 500;
		color: var(--color-text-muted);
	}

	.add {
		padding: 6px 6px 0;
	}

	.option {
		position: relative;
		display: flex;
		align-items: center;
		gap: 10px;
		min-height: 42px;
		margin: 0 -4px;
		padding: 6px 10px;
		border: 1px solid transparent;
		border-radius: var(--radius);
		font-size: 14px;
		cursor: pointer;
	}

	.tiles .option {
		flex: 1 0 auto;
		margin: 0;
		padding: 6px 8px;
		gap: 8px;
		border-color: var(--color-border);
		font-size: 13px;
	}

	.option.on,
	.tiles .option.on {
		border-color: var(--color-accent);
		background: var(--color-accent-tint);
	}

	.option:has(:focus-visible) {
		outline: 2px solid var(--color-accent);
		outline-offset: 2px;
	}

	/* Нажимается вся строка; отметку показывает она сама. */
	input {
		position: absolute;
		inset: 0;
		margin: 0;
		opacity: 0;
		cursor: pointer;
	}

	/* Плитка как у `EntityIcon`: стрелки среди его знаков нет. */
	.arrow {
		display: inline-flex;
		flex: none;
		align-items: center;
		justify-content: center;
		width: 28px;
		height: 28px;
		border-radius: var(--radius);
		background: var(--color-accent-tint);
		color: var(--color-accent);
	}

	.dot {
		display: inline-flex;
		justify-content: center;
		flex: none;
		width: 16px;
	}

	.name {
		flex: 1;
		min-width: 0;
		overflow-wrap: anywhere;
	}

	small {
		display: block;
		font-size: 12.5px;
		color: var(--color-text-muted);
	}

	.option > small {
		max-width: 50%;
		text-align: right;
	}

	.tick {
		display: inline-flex;
		flex: none;
		color: var(--color-accent);
	}

	.gone {
		margin: 8px 0 0;
		color: var(--color-error);
	}
</style>
