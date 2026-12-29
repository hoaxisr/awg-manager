<!-- Свои способы: что открывают, где закреплены; проверить на сайтах и удалить. -->
<script lang="ts">
	import CardRow from '$lib/components/routing/CardRow.svelte';
	import Details from '$lib/components/routing/Details.svelte';
	import Notice from '$lib/components/routing/Notice.svelte';
	import { Button, ConfirmModal, SideDrawer } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import type { DesyncStore } from './desync.svelte';
	import type { Strategy } from './desyncTypes';
	import { errorView } from './errors';
	import { refusedWay } from './strategyReasons';
	import { partWords } from './strategyWords';

	interface Props {
		store: DesyncStore;
		readonly: boolean;
		oncheck: (text: string) => void;
		onclose: () => void;
	}

	let { store, readonly, oncheck, onclose }: Props = $props();

	const own = $derived((store.strategies ?? []).filter((s) => s.kind === 'user'));
	const refusal = $derived(store.actionError === null ? null : errorView(store.actionError));
	let removing = $state.raw<Strategy | null>(null);

	function statusOf(s: Strategy): { note?: string; bad?: string } {
		if (s.error) return { bad: refusedWay(s).text };
		const words = [partWords(s.parts)];
		const { won = 0, tried = 0, names = [] } = s.stats ?? {};
		if (won) words.push(m.m_firc_own_opens({ names: names.slice(0, 3).join(', '), count: won }));
		else if (tried) words.push(m.m_firc_own_none({ count: tried }));
		if (s.groups?.length) words.push(m.m_firc_own_pinned({ groups: s.groups.join(', ') }));
		return { note: words.filter(Boolean).join('. ') };
	}
</script>

<SideDrawer open title={m.m_firc_ways_own()} onClose={onclose}>
	{#if refusal}<Notice tone="error" details={refusal.details}>{refusal.text}</Notice>{/if}
	{#each own as s (s.name)}
		<CardRow title={s.name} {...statusOf(s)}>
			{#snippet below()}<Details text={s.error ? refusedWay(s).raw : null} />{/snippet}
			{#if !readonly}
				{#if s.text && !s.error}
					<Button variant="link" ariaLabel={m.m_firc_own_check_named({ name: s.name })} onclick={() => oncheck(s.text!)}>
						{m.m_firc_own_check()}
					</Button>
				{/if}
				<Button variant="link-danger" ariaLabel={m.m_firc_own_delete_named({ name: s.name })} disabled={store.pending.size > 0} onclick={() => (removing = s)}>
					{m.common_delete()}
				</Button>
			{/if}
		</CardRow>
	{:else}
		<p class="kv-muted">{m.m_firc_own_empty()}</p>
	{/each}
</SideDrawer>

<ConfirmModal
	open={removing !== null}
	title={m.m_firc_own_delete_title({ name: removing?.name ?? '' })}
	message={m.m_firc_own_delete_text()}
	onConfirm={() => {
		const { name } = removing!;
		removing = null;
		void store.deleteStrategy(name);
	}}
	onClose={() => (removing = null)}
/>
