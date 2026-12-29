<script lang="ts">
	// Списки по ссылкам: через что скачиваются, как часто обновляются и скачались ли.
	import { Button, StatusDot, type StatusDotVariant } from '$lib/components/ui';
	import EntityIcon from '$lib/components/ui/EntityIcon.svelte';
	import { m } from '$lib/i18n';
	import Notice from '$lib/components/routing/Notice.svelte';
	import SectionBar from '$lib/components/routing/SectionBar.svelte';
	import type { CoreTunnel, Model, RuleSet, ShoesState } from './api';
	import { listIcon } from './icons';
	import { listNotes, type ListNote } from './listNotes';
	import type { Draft } from './model';
	import { listStatus, titleOf } from './view';

	interface Props {
		draft: Draft;
		/** Сохранённая модель: состояние — о её адресах. */
		base: Model;
		state: ShoesState | null;
		tunnels: CoreTunnel[] | null;
		/** Отказ сохранения: номер списка и слова. */
		error?: { index: number; text: string } | null;
		/** `null` — новый. */
		onopen: (tag: string | null) => void;
		/** Готовые наборы. */
		onsets: () => void;
	}

	let { draft, base, state: s, tunnels, error = null, onopen, onsets }: Props = $props();

	const id = $props.id();
	const model = $derived(draft.model);

	const notes = (set: RuleSet, i: number): ListNote[] => [
		...listNotes(set, base, draft, s, tunnels),
		...(error?.index === i ? [{ text: error.text, tone: 'bad' as const }] : []),
	];

	const DOTS: Record<string, StatusDotVariant> = { loaded: 'success', failed: 'error' };
</script>

{#if s?.ruleListsError}
	<Notice tone="warn" details="{s.ruleListsError.code}: {s.ruleListsError.message}">{m.m_shoes_lists_not_followed()}</Notice>
{/if}
<div id="rows-list">
	<SectionBar text={m.m_shoes_lists_desc()}>
		<Button size="md" onclick={() => onopen(null)}>{m.m_shoes_list_from_link()}</Button>
		<Button size="md" variant="primary" onclick={onsets}>{m.m_shoes_list_from_sets()}</Button>
	</SectionBar>
	<ul>
		{#each model.ruleSets as set, i (set.tag)}
			{@const dot = DOTS[listStatus(set, base, draft, s)]}
			<li data-row>
				<button type="button" aria-labelledby="{id}-{i}" aria-describedby="{id}-{i}-notes" onclick={() => onopen(set.tag)}>
					<EntityIcon name={listIcon(set.url)} size={36} />
					<span class="text">
						<strong id="{id}-{i}">{titleOf(set)}</strong>
						<span id="{id}-{i}-notes">
							{#each notes(set, i) as { text, tone } (text)}<small class={tone}>{text}</small>{/each}
						</span>
					</span>
					{#if dot}<StatusDot variant={dot} />{/if}
				</button>
			</li>
		{/each}
	</ul>
</div>

<style>
	ul {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(min(280px, 100%), 1fr));
		gap: 12px;
		margin: 0;
		padding: 0;
		list-style: none;
	}

	li {
		display: flex;
	}

	button {
		display: flex;
		align-items: center;
		gap: 12px;
		width: 100%;
		padding: 12px 14px;
		border: 1px solid var(--color-border);
		border-radius: var(--radius);
		background: var(--color-bg-secondary);
		color: var(--color-text-primary);
		font: inherit;
		font-size: 14px;
		text-align: left;
		cursor: pointer;
	}

	button:hover {
		background: var(--color-bg-hover);
	}

	button:focus-visible {
		outline: 2px solid var(--color-accent);
		outline-offset: 2px;
	}

	.text {
		flex: 1;
		min-width: 0;
		overflow-wrap: anywhere;
	}

	strong {
		font-weight: 500;
	}

	small {
		display: block;
		font-size: 13px;
		color: var(--color-text-muted);
	}

	.bad {
		color: var(--color-error);
	}

	.warned {
		color: var(--color-warning);
	}
</style>
