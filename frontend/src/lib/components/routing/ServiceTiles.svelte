<!-- Выбор сервисов плитками, с поиском. Отмеченное поиском не снимается. -->
<script lang="ts">
	import { Check } from 'lucide-svelte';
	import { Checkbox, Input } from '$lib/components/ui';
	import EntityIcon from '$lib/components/ui/EntityIcon.svelte';
	import { m } from '$lib/i18n';

	interface Props {
		items: { id: string; icon: string; title: string }[];
		chosen: string[];
		onchange: (ids: string[]) => void;
		searchLabel: string;
		/** Находятся только поиском по названию; отмеченные остаются на экране. */
		extra?: { id: string; icon: string; title: string }[];
	}

	let { items, chosen, onchange, searchLabel, extra = [] }: Props = $props();

	/** Наборов в каталоге тысячи: показываются первые. */
	const SHOWN = 30;

	let search = $state('');
	const found = $derived.by(() => {
		const word = search.trim().toLowerCase();
		const more = word ? extra.filter((x) => x.title.toLowerCase().includes(word) && !chosen.includes(x.id)).slice(0, SHOWN) : [];
		return [
			...items.filter((x) => [x.title, x.id].some((v) => v.toLowerCase().includes(word))),
			...extra.filter((x) => chosen.includes(x.id)),
			...more,
		];
	});
</script>

<Input type="search" ariaLabel={searchLabel} placeholder={searchLabel} value={search} oninput={(v) => (search = v)} fullWidth />
{#if found.length === 0}
	<p role="status">{m.common_nothing_found()}</p>
{:else}
	<div class="tiles">
		{#each found as { id, icon, title } (id)}
			{@const on = chosen.includes(id)}
			<div class="tile" class:on>
				<Checkbox label={title} hideLabel checked={on} onchange={(next) => onchange(next ? [...chosen, id] : chosen.filter((x) => x !== id))} />
				<EntityIcon name={icon} />
				<span aria-hidden="true">{title}</span>
				{#if on}<span class="tick" aria-hidden="true"><Check size={16} /></span>{/if}
			</div>
		{/each}
	</div>
{/if}

<style>
	p {
		margin: 0;
		color: var(--color-text-secondary);
	}

	.tiles {
		display: grid;
		grid-template-columns: repeat(3, minmax(0, 1fr));
		gap: 8px;
	}

	.tile {
		position: relative;
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: 6px;
		padding: 12px 3px;
		border: 1px solid var(--color-border);
		border-radius: var(--radius);
		font-size: 13px;
		text-align: center;
		overflow-wrap: anywhere;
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
