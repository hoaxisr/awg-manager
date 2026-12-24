<script lang="ts">
	// Списки по ссылкам: через что скачиваются, как часто обновляются и скачались ли.
	import { Button, StatusDot } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import type { CoreTunnel, Model, RuleSet, ShoesState } from './api';
	import { tooOften, type Draft } from './model';
	import Notice from './Notice.svelte';
	import SectionTable from './SectionTable.svelte';
	import { listStatus, titleOf, tunnelName, tunnelUse } from './view';
	import { intervalText } from './words';

	interface Props {
		draft: Draft;
		/** Сохранённая модель: состояние — о её адресах. */
		base: Model;
		state: ShoesState | null;
		tunnels: CoreTunnel[] | null;
		/** Отказ сохранения: строка и слова. */
		error?: { index: number; text: string } | null;
		/** `null` — новый. */
		onopen: (tag: string | null) => void;
		/** Готовые наборы. */
		onsets: () => void;
	}

	let { draft, base, state: s, tunnels, error = null, onopen, onsets }: Props = $props();

	const model = $derived(draft.model);

	function through(set: RuleSet): string {
		if (set.via === null) return m.m_shoes_list_direct();
		const text = m.m_shoes_list_through({ name: tunnelName(set.via, tunnels) });
		const use = tunnelUse(set.via, s, tunnels);
		if (use === 'stopped') return `${text}, ${m.m_shoes_tunnel_stopped()}`;
		return use === 'deleted' ? `${text}, ${m.m_shoes_tunnel_deleted()}` : text;
	}

	function loaded(tag: string): string {
		const ranges = s?.ruleLists.find((l) => l.tag === tag)?.ranges ?? 0;
		// Без адресов — список сайтов.
		return ranges === 0 ? m.m_shoes_list_loaded() : m.m_shoes_list_loaded_ranges({ count: ranges });
	}
</script>

{#if s?.ruleListsError}
	<Notice tone="warn" details="{s.ruleListsError.code}: {s.ruleListsError.message}">{m.m_shoes_lists_not_followed()}</Notice>
{/if}
<SectionTable id="shoes-list" columns={[m.m_shoes_col_list(), m.m_shoes_col_interval(), m.m_shoes_col_state()]} empty={model.ruleSets.length === 0}>
	{#each model.ruleSets as set, i (set.tag)}
		{@const status = listStatus(set, base, draft, s)}
		<tr>
			<td class="main">
				<button type="button" class="kv-link" onclick={() => onopen(set.tag)}>{titleOf(set)}</button>
				<small>{through(set)}</small>
				{#if error?.index === i}<small class="bad">{error.text}</small>{/if}
			</td>
			<td>
				<span class="phone">{m.m_shoes_col_interval()}:</span>
				{intervalText(set.updateInterval)}
				{#if model.ruleCacheDir !== null && tooOften(set.updateInterval)}
					<small class="bad">{m.m_shoes_field_interval()}</small>
				{/if}
			</td>
			<td>
				<span class="phone">{m.m_shoes_col_state()}:</span>
				{#if status === 'failed'}
					<span class="dot"><StatusDot variant="error" /></span>{m.m_shoes_list_failed()}
				{:else if status === 'loaded'}
					<span class="dot"><StatusDot variant="success" /></span>{loaded(set.tag)}
				{:else}
					{status === 'unused' ? m.m_shoes_list_unused() : '—'}
				{/if}
				{#if s?.listsOverLimit.some((l) => l.tag === set.tag)}
					<small class="warned">{m.m_shoes_list_too_big()}</small>
				{/if}
			</td>
		</tr>
	{/each}
	{#snippet actions()}
		<Button size="md" onclick={onsets}>{m.m_shoes_list_from_sets()}</Button>
		<Button size="md" onclick={() => onopen(null)}>{m.m_shoes_list_from_link()}</Button>
	{/snippet}
</SectionTable>

<style>
	.dot {
		margin-right: 8px;
	}
</style>
