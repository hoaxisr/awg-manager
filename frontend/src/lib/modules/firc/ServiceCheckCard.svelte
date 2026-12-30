<!-- «Проверка сервиса»: страница и открывается ли она через нынешний туннель. -->
<script lang="ts">
	import { Dropdown, Input, StatusDot, type StatusDotVariant } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { formatEvery } from '$lib/utils/format';
	import CardRow from '$lib/components/routing/CardRow.svelte';
	import { checkSuggestions } from './checkUrl';
	import type { GroupEdit } from './groupsApi';
	import type { Group, IfaceState } from './groupTypes';
	import PageCard from '$lib/components/routing/PageCard.svelte';
	import { tunnelsOf } from './targetChoice';

	interface Props {
		/** С правками. */
		group: Group;
		saved: Group;
		/** Как часто `fircd` проверяет, секунды. */
		interval?: number;
		readonly: boolean;
		problem?: string;
		onedit: (change: GroupEdit) => void;
	}

	let { group, saved, interval, readonly, problem, onedit }: Props = $props();

	const STATES: Record<NonNullable<IfaceState['check']>, [StatusDotVariant, () => string]> = {
		opens: ['success', m.m_firc_check_opens],
		blocked: ['error', m.m_firc_check_blocked],
		unknown: ['muted', m.m_firc_check_unknown],
		unchecked: ['muted', m.m_firc_check_unchecked],
	};

	/** Набранное: в недописанном адресе ошибку не ищем, но в черновике он уже есть. */
	const url = $derived(group.check ?? '');
	const active = $derived(saved.active ?? tunnelsOf(saved)[0]);
	const found = $derived(saved.interfaces?.find((i) => i.name === active)?.check);
	/** Проверяли прежний адрес: о новом ничего не известно. */
	const state = $derived(url && url === saved.check && found ? STATES[found] : null);
	const suggestions = $derived(url || readonly ? [] : checkSuggestions(group.rules));
	const every = $derived(interval && found !== 'unchecked' ? m.m_firc_check_every({ every: formatEvery(interval) }) : undefined);
</script>

<PageCard id="check" title={m.m_firc_card_check()} help={m.m_firc_check_desc()} {problem}>
	<div class="field">
		<Input
			label={m.m_firc_check_url()}
			value={url}
			placeholder="https://"
			spellcheck={false}
			disabled={readonly}
			oninput={(v) => onedit({ check: v.trim() })}
			fullWidth
		/>
	</div>
	{#if suggestions.length}
		<Dropdown
			plain
			actionLabel={m.m_firc_check_pick()}
			placeholder={m.m_firc_check_pick()}
			options={suggestions.map((value) => ({ value, label: value }))}
			onchange={(check) => onedit({ check })}
		/>
	{/if}
	{#if state}
		<div class="state">
			<CardRow title={state[1]()} note={every}>
				{#snippet lead()}<StatusDot variant={state[0]} />{/snippet}
			</CardRow>
		</div>
	{/if}
</PageCard>

<style>
	.field {
		margin: 16px 0 0;
	}

	.state > :global(.row) {
		border-top: 0;
	}
</style>
