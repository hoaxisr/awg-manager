<!-- Значок группы: кнопка с ним слева от поля, выбор раскрывается под ними. Свои значки — сразу, поиск — и по каталогу. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { Input } from '$lib/components/ui';
	import EntityIcon from '$lib/components/ui/EntityIcon.svelte';
	import { m } from '$lib/i18n';
	import CatalogIcons from './CatalogIcons.svelte';
	import { iconChoices, type ExtraIcon } from './iconChoices';
	import IconTiles from './IconTiles.svelte';

	interface Props {
		/** Имя значка; без него — общий, и отмечать нечего. */
		value: string | undefined;
		onchange: (name: string) => void;
		/** Находятся только поиском. */
		extra?: ExtraIcon[];
		/** Поле справа от кнопки. */
		children: Snippet;
	}

	let { value, onchange, extra, children }: Props = $props();

	const TITLES = { marks: m.icons_marks, services: m.icons_services, countries: m.icons_countries };
	const id = $props.id();
	let open = $state(false);
	let search = $state('');
	const found = $derived(iconChoices(search, extra));
</script>

<div class="line">
	<button
		type="button"
		class="current"
		aria-label={m.icon_pick()}
		title={m.icon_pick()}
		aria-expanded={open}
		aria-controls={id}
		onclick={() => (open = !open)}
	>
		<EntityIcon name={value} size={40} />
	</button>
	<div class="field">{@render children()}</div>
</div>
{#if open}
	<div class="picker" {id}>
		<Input
			type="search"
			ariaLabel={m.icons_search()}
			placeholder={m.icons_search()}
			value={search}
			oninput={(v) => (search = v)}
			fullWidth
		/>
		{#each found as { section, icons } (section)}
			<IconTiles title={TITLES[section]()} {icons} {value} {onchange} />
		{/each}
		{#if search.trim()}
			<CatalogIcons search={search.trim()} {value} {onchange} />
		{/if}
	</div>
{/if}

<style>
	.line {
		display: flex;
		align-items: flex-start;
		gap: 12px;
	}

	/* Кнопка на 4 px выше поля: ставим их по одной середине. */
	.field {
		flex: 1;
		min-width: 0;
		padding-top: 2px;
	}

	.current {
		display: inline-flex;
		padding: 1px;
		border: 1px solid var(--color-accent);
		border-radius: var(--radius);
		background: none;
		cursor: pointer;
	}

	.current:focus-visible {
		outline: 2px solid var(--color-accent);
		outline-offset: 2px;
	}

	.picker {
		padding: 12px;
		border: 1px solid var(--color-border);
		border-radius: var(--radius);
	}
</style>
