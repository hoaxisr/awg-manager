<!-- Окно выбора готовых наборов: частые, а по ссылке — разделы; каждый набор показан один раз. -->
<script lang="ts">
	import { tick, type Snippet } from 'svelte';
	import { Button } from '$lib/components/ui';
	import { locale, m } from '$lib/i18n';
	import ServiceTiles, { type Tile } from '../ServiceTiles.svelte';
	import { CATALOG, CATEGORIES, coveredBy, lockedBy, POPULAR, setById, type ReadySet } from './sets';

	interface Props {
		chosen: string[];
		onchange: (ids: string[]) => void;
		searchLabel: string;
		/** Такой список уже есть. */
		there: (url: string) => boolean;
		/** Пояснение набора словами движка. */
		noticeOf: (set: ReadySet) => string | undefined;
		/** Не из готовых: только поиском. */
		extra?: Tile[];
		/** Отмечено там, откуда открыли окно: видно и заперто. */
		taken?: string[];
		/** Под поиском, пока ищут. */
		status?: Snippet;
	}

	let { chosen, onchange, searchLabel, there, noticeOf, extra = [], taken = [], status }: Props = $props();

	let opened = $state(false);
	let search = $state('');
	let root: HTMLElement;

	/** Ссылка исчезает вместе с фокусом: он уходит на первый раскрытый раздел. */
	async function open() {
		opened = true;
		await tick();
		root.querySelectorAll('h3')[1]?.focus({ preventScroll: true });
	}

	const about = (set: ReadySet) => [noticeOf(set), there(set.url) ? m.m_sets_there_note() : ''].filter(Boolean).join('. ');

	function tile(set: ReadySet, group: string, folded = false): Tile {
		const mine = taken.includes(set.id);
		const locked = mine ? m.m_sets_in_rule() : lockedBy(set.id, [...chosen, ...taken]);
		return {
			id: set.id,
			icon: set.icon,
			title: set.name[locale.current],
			words: [set.name.ru, set.name.en],
			group,
			folded: folded && !mine,
			locked,
			mark: there(set.url) ? m.m_sets_there() : undefined,
			about: locked ?? about(set),
		};
	}

	const items = $derived([
		...POPULAR.flatMap((id) => setById(id) ?? []).map((x) => tile(x, m.m_sets_popular())),
		...Object.entries(CATEGORIES).flatMap(([category, title]) =>
			CATALOG.filter((x) => x.category === category && !POPULAR.includes(x.id)).map((x) => tile(x, title(), !opened)),
		),
	]);

	/** Пояснения отмеченных: видны без наведения, плитки от них не двигаются. */
	const notes = $derived(
		CATALOG.filter((x) => chosen.includes(x.id) && !coveredBy(x.id, chosen) && about(x)).map((x) => ({ id: x.id, name: x.name[locale.current], text: about(x) })),
	);
</script>

<div class="picker" bind:this={root}>
	<ServiceTiles {items} {extra} {chosen} {searchLabel} {onchange} {status} bind:search />
	{#if !opened && !search.trim()}
		<div><Button variant="link" onclick={open}>{m.m_sets_all({ count: CATALOG.length })}</Button></div>
	{/if}
	{#if notes.length > 0}
		<ul aria-hidden="true">
			{#each notes as { id, name, text } (id)}
				<li><b>{name}.</b> {text}</li>
			{/each}
		</ul>
	{/if}
</div>

<style>
	.picker {
		display: flex;
		flex-direction: column;
		gap: 14px;
	}

	ul {
		position: sticky;
		/* Отступ тела окна снизу (`SideDrawer`): иначе под пояснением проглядывают плитки. */
		bottom: -24px;
		z-index: 1;
		max-height: 30vh;
		overflow-y: auto;
		margin: 0;
		padding: 8px 12px;
		list-style: none;
		background: var(--color-bg-secondary);
		border: 1px solid var(--color-accent);
		border-radius: var(--radius);
		font-size: 13px;
		line-height: 1.45;
	}

	li + li {
		margin-top: 6px;
	}
</style>
