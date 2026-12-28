<!-- Значок группы: кнопка с ним слева от поля, выбор раскрывается под ними. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { Input } from '$lib/components/ui';
	import EntityIcon from '$lib/components/ui/EntityIcon.svelte';
	import { m } from '$lib/i18n';
	import { iconChoices, type ExtraIcon } from './iconChoices';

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
			<fieldset>
				<legend>{TITLES[section]()}</legend>
				<div class="icons">
					{#each icons as icon (icon.id)}
						<button
							type="button"
							class="choice"
							aria-label={icon.name}
							title={icon.name}
							aria-pressed={icon.id === value}
							onclick={() => onchange(icon.id)}
						>
							<EntityIcon name={icon.id} size={36} />
						</button>
					{/each}
				</div>
			</fieldset>
		{:else}
			<p role="status">{m.common_nothing_found()}</p>
		{/each}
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

	.current,
	.choice {
		display: inline-flex;
		padding: 1px;
		border: 1px solid transparent;
		border-radius: var(--radius);
		background: none;
		cursor: pointer;
	}

	.current {
		border-color: var(--color-accent);
	}

	.current:focus-visible,
	.choice:focus-visible {
		outline: 2px solid var(--color-accent);
		outline-offset: 2px;
	}

	.choice:hover {
		border-color: var(--color-border);
	}

	.choice[aria-pressed='true'] {
		border-color: var(--color-accent);
	}

	.picker {
		padding: 12px;
		border: 1px solid var(--color-border);
		border-radius: var(--radius);
	}

	fieldset {
		min-width: 0;
		margin: 12px 0 0;
		padding: 0;
		border: 0;
	}

	legend {
		margin-bottom: 6px;
		padding: 0;
		font-size: 13px;
		font-weight: 500;
		color: var(--color-text-secondary);
	}

	.icons {
		display: flex;
		flex-wrap: wrap;
		gap: 6px;
	}

	p {
		margin: 12px 0 0;
		color: var(--color-text-secondary);
	}
</style>
