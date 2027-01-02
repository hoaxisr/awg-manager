<!-- Списки правила: у нового — плитки наборов, у сохранённого — строки с крестиком. -->
<script lang="ts">
	import { tick } from 'svelte';
	import { X } from 'lucide-svelte';
	import CardRow from '$lib/components/routing/CardRow.svelte';
	import PageCard from '$lib/components/routing/PageCard.svelte';
	import ServiceTiles, { type Tile } from '$lib/components/routing/ServiceTiles.svelte';
	import { CATALOG, lockedBy, POPULAR, setById } from '$lib/components/routing/sets/sets';
	import { Button, IconButton, RowMenu, RowMenuItem } from '$lib/components/ui';
	import EntityIcon from '$lib/components/ui/EntityIcon.svelte';
	import { locale, m } from '$lib/i18n';
	import type { CoreTunnel, Model, ShoesState } from '../api';
	import { listOfSet } from '../catalog';
	import { AUTOLIST_ICON, listIcon } from '../icons';
	import { listNotes } from '../listNotes';
	import { autolistGone, autolistSites } from '../ruleWords';
	import { titleOf, type RuleRow } from '../view';
	import type { RuleDraft } from './ruleDraft.svelte';

	interface Props {
		draft: RuleDraft;
		/** Правило, каким оно выйдет. */
		row: RuleRow;
		tiles: boolean;
		model: Model;
		/** Сохранённая модель: состояние — о её адресах. */
		base: Model;
		state: ShoesState | null;
		tunnels: CoreTunnel[] | null;
		onaddlist: (from: 'list' | 'sets', added: (tags: string[]) => void, taken: string[]) => void;
	}

	let { draft, row, tiles, model, base, state: s, tunnels, onaddlist }: Props = $props();

	const add = (from: 'list' | 'sets') => onaddlist(from, draft.addLists, draft.setIds);

	const popular = $derived(POPULAR.flatMap((id) => setById(id) ?? []));
	/** Списки, у которых нет своей плитки набора. */
	const own = $derived(
		model.ruleSets.filter((x) => !popular.some((p) => listOfSet(model, p.url)?.tag === x.tag)),
	);
	const items = $derived<Tile[]>([
		...popular.map((x): Tile => {
			const locked = lockedBy(x.id, draft.setIds);
			return {
				id: x.id,
				icon: x.icon,
				title: x.name[locale.current],
				locked,
				about: locked ?? x.notice?.[locale.current],
			};
		}),
		...own.map((x): Tile => ({ id: `list:${x.tag}`, icon: listIcon(x.url), title: titleOf(x) })),
	]);
	const chosen = $derived([
		...popular
			.filter((x) => draft.picked.includes(x.id) || draft.ruleSets.includes(listOfSet(model, x.url)?.tag ?? ''))
			.map((x) => x.id),
		...own.filter((x) => draft.ruleSets.includes(x.tag)).map((x) => `list:${x.tag}`),
	]);

	function choose(ids: string[]) {
		const on = ids.find((id) => !chosen.includes(id));
		const id = on ?? chosen.find((x) => !ids.includes(x));
		if (id === undefined) return;
		if (id.startsWith('list:')) draft.listOn(id.slice(5), on !== undefined);
		else draft.setOn(id, on !== undefined);
	}

	const rows = $derived(draft.ruleSets.map((tag) => ({ tag, set: model.ruleSets.find((x) => x.tag === tag) })));
	const rest = $derived(model.ruleSets.filter((x) => !draft.ruleSets.includes(x.tag)));

	function noteOf(set: Model['ruleSets'][number]) {
		// «Не используется» здесь неуместно: правило ещё не взято в черновик.
		const notes = listNotes(set, base, { model, ruleKeys: [] }, s, tunnels).filter((n) => n.text !== m.m_shoes_list_unused());
		const of = (...tones: (string | undefined)[]) => notes.filter((n) => tones.includes(n.tone)).map((n) => n.text).join(' · ');
		return { note: of(undefined), warn: of('warned'), bad: of('bad') };
	}

	let root = $state<HTMLDivElement>();
	const addButton = () => root?.querySelector<HTMLElement>('[aria-haspopup="menu"]');

	/** Строки с фокусом больше нет: он — на той, что встала на её место, а без неё — на «Добавить». */
	async function remove(off: () => void, i: number) {
		off();
		await tick();
		const crosses = root?.querySelectorAll<HTMLElement>('.row button') ?? [];
		(crosses[i] ?? addButton())?.focus();
	}

	async function addOwn(tag: string) {
		draft.listOn(tag, true);
		await tick();
		addButton()?.focus();
	}
</script>

<div bind:this={root}>
	<PageCard id="rule-lists" title={m.m_shoes_rule_ready()}>
		{#snippet actions()}
			{#if !tiles}
				<RowMenu ariaLabel={m.m_shoes_rule_list_add()} text={m.common_add()}>
					{#snippet menu(close: () => void)}
						<RowMenuItem {close} onclick={() => add('sets')}>{m.m_shoes_rule_add_sets()}</RowMenuItem>
						<RowMenuItem {close} onclick={() => add('list')}>{m.m_shoes_rule_add_link()}</RowMenuItem>
						{#each rest as set, i (set.tag)}
							<RowMenuItem {close} divider={i === 0} onclick={() => void addOwn(set.tag)}>{titleOf(set)}</RowMenuItem>
						{/each}
					{/snippet}
				</RowMenu>
			{/if}
		{/snippet}
		{#if tiles}
			<div class="tiles">
				<ServiceTiles {items} {chosen} onchange={choose} />
			</div>
			<div class="kv-links">
				<Button variant="link" onclick={() => add('sets')}>{m.m_sets_all({ count: CATALOG.length })}</Button>
				<Button variant="link" onclick={() => add('list')}>{m.m_shoes_rule_list_link()}</Button>
			</div>
		{:else}
			{#if draft.autolist}
				{@const title = m.m_shoes_rule_autolist()}
				<CardRow {title} note={autolistSites(row).join()} bad={autolistGone(row)}>
					{#snippet lead()}<EntityIcon name={AUTOLIST_ICON} />{/snippet}
					<IconButton ariaLabel={m.m_shoes_rule_list_remove({ name: title })} onclick={() => void remove(() => (draft.autolist = false), 0)}><X /></IconButton>
				</CardRow>
			{/if}
			{#each rows as { tag, set }, i (tag)}
				{@const title = set ? titleOf(set) : tag}
				{@const notes = set ? noteOf(set) : undefined}
				<CardRow {title} note={notes?.note} warn={notes?.warn} bad={notes?.bad}>
					{#snippet lead()}<EntityIcon name={listIcon(set?.url ?? '')} />{/snippet}
					<IconButton ariaLabel={m.m_shoes_rule_list_remove({ name: title })} onclick={() => void remove(() => draft.listOn(tag, false), i + Number(draft.autolist))}><X /></IconButton>
				</CardRow>
			{/each}
			{#if !draft.autolist && rows.length === 0}<p class="kv-muted">{m.m_shoes_rule_lists_none()}</p>{/if}
		{/if}
	</PageCard>
</div>

<style>
	.tiles {
		container-type: inline-size;
		--tile-height: 92px;
	}

	/* Четыре в ряд, где им хватает ширины. */
	@container (min-width: 400px) {
		.tiles > :global(div) {
			--tile-columns: 4;
		}
	}
</style>
