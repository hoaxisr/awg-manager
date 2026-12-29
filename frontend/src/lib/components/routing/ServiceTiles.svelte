<!-- Выбор плитками, с поиском и разделами. Отмеченное поиском не снимается. -->
<script lang="ts" module>
	export interface Tile {
		id: string;
		icon: string;
		title: string;
		/** По ним тоже ищут. */
		words?: string[];
		/** Заголовок раздела; одинаковые стоят подряд. */
		group?: string;
		/** Подпись: отмечено чужим выбором и не снимается. */
		locked?: string;
		/** Короткая пометка под названием. */
		mark?: string;
		/** Пояснение: его читает диктор. */
		about?: string;
		/** Видна только отмеченной или найденной поиском. */
		folded?: boolean;
	}
</script>

<script lang="ts">
	import type { Snippet } from 'svelte';
	import { Check } from 'lucide-svelte';
	import { Checkbox, Input } from '$lib/components/ui';
	import EntityIcon from '$lib/components/ui/EntityIcon.svelte';
	import { m } from '$lib/i18n';

	interface Props {
		items: Tile[];
		chosen: string[];
		onchange: (ids: string[]) => void;
		/** Без него поиска нет. */
		searchLabel?: string;
		/** Находятся только поиском по названию; отмеченные остаются на экране. */
		extra?: Tile[];
		/** Под поиском, пока ищут: появляясь само, оно сдвигало бы плитки под пальцем. */
		status?: Snippet;
		/** Что ищут. */
		search?: string;
	}

	let { items, chosen, onchange, searchLabel, extra = [], status, search = $bindable('') }: Props = $props();

	/** Наборов в каталоге тысячи: показываются первые. */
	const SHOWN = 30;

	const uid = $props.id();
	const groups = $derived.by(() => {
		const word = search.trim().toLowerCase();
		const more = word ? extra.filter((x) => x.title.toLowerCase().includes(word) && !chosen.includes(x.id)).slice(0, SHOWN) : [];
		const found = [
			...items.filter((x) =>
				word ? [x.title, x.id, ...(x.words ?? [])].some((v) => v.toLowerCase().includes(word)) : !x.folded || chosen.includes(x.id),
			),
			...extra.filter((x) => chosen.includes(x.id)),
			...more,
		];
		// `Map.groupBy` есть не во всех браузерах, которыми открывают роутер.
		const by = new Map<string, Tile[]>();
		for (const x of found) by.set(x.group ?? '', [...(by.get(x.group ?? '') ?? []), x]);
		return [...by];
	});
</script>

{#if searchLabel}
	<Input type="search" ariaLabel={searchLabel} placeholder={searchLabel} value={search} oninput={(v) => (search = v)} fullWidth />
{/if}
{#if search.trim()}{@render status?.()}{/if}
{#each groups as [title, tiles], i (title)}
	<div role={title ? 'group' : undefined} aria-labelledby={title ? `${uid}-${i}` : undefined}>
		{#if title}<h3 id="{uid}-{i}" tabindex="-1">{title}</h3>{/if}
		<div class="tiles">
			{#each tiles as { id, icon, title, locked, mark, about } (id)}
				{@const on = locked !== undefined || chosen.includes(id)}
				{#snippet note()}{about}{/snippet}
				<div class="tile" class:on>
					<Checkbox
						label={title}
						hideLabel
						checked={on}
						disabled={locked !== undefined}
						note={about ? note : undefined}
						onchange={(next) => onchange(next ? [...chosen, id] : chosen.filter((x) => x !== id))}
					/>
					<EntityIcon name={icon} />
					<span aria-hidden="true">{title}</span>
					{#if locked ?? mark}<small aria-hidden="true">{locked ?? mark}</small>{/if}
					{#if on}<span class="tick" aria-hidden="true"><Check size={16} /></span>{/if}
				</div>
			{/each}
		</div>
	</div>
{:else}
	<p role="status">{m.common_nothing_found()}</p>
{/each}

<style>
	p {
		margin: 0;
		color: var(--color-text-secondary);
	}

	h3 {
		margin: 0 0 8px;
		font-size: 15px;
		font-weight: 500;
	}

	.tiles {
		display: grid;
		grid-template-columns: repeat(var(--tile-columns, 3), minmax(0, 1fr));
		gap: 8px;
	}

	.tile {
		position: relative;
		display: flex;
		flex-direction: column;
		align-items: center;
		justify-content: center;
		gap: 6px;
		/* Место под подпись есть заранее: от отметки плитки не растут. */
		min-height: var(--tile-height, 124px);
		padding: 10px 3px;
		border: 1px solid var(--color-border);
		border-radius: var(--radius);
		font-size: 13px;
		line-height: 1.3;
		text-align: center;
		overflow-wrap: anywhere;
	}

	small {
		font-size: 11px;
		line-height: 1.25;
		color: var(--color-text-muted);
	}

	.on {
		border-color: var(--color-accent);
		background: var(--color-accent-tint);
	}

	.tile:has(:global(:focus-visible)) {
		outline: 2px solid var(--color-accent);
		outline-offset: 2px;
	}

	/* Нажимается вся плитка; галку показывает она сама. */
	.tile > :global(label) {
		position: absolute;
		inset: 0;
		opacity: 0;
	}

	.tick {
		position: absolute;
		top: 6px;
		right: 6px;
		display: inline-flex;
		color: var(--color-accent);
	}
</style>
