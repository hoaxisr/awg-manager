<!-- Почему сайты не ищутся: чего не хватает у Shoes или что случилось с самим поиском, и что с этим сделать. -->
<script lang="ts">
	import Notice from '$lib/components/routing/Notice.svelte';
	import { Button } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { UPDATES_HREF } from '$lib/utils/settingsLink';
	import type { State } from './api';

	/** `choosing` — направление выбирают на этом же экране. */
	let { state, choosing }: { state: State; choosing: boolean } = $props();
</script>

{#if state.shoes === 'absent'}
	<Notice tone="warn" text={m.m_autolist_absent_text()}>
		{m.m_autolist_absent()}
		{#snippet actions()}<Button size="md" variant="primary" href={UPDATES_HREF}>{m.m_autolist_to_components()}</Button>{/snippet}
	</Notice>
{:else if state.shoes === 'waiting'}
	<Notice tone="warn" text={m.m_autolist_waiting_text()}>
		{m.m_autolist_waiting()}
		{#snippet actions()}<Button size="md" href="/engine/shoes">{m.m_autolist_to_routing()}</Button>{/snippet}
	</Notice>
{:else if state.shoes === 'noDns'}
	<Notice tone="warn" text={m.m_autolist_no_dns_text()}>
		{m.m_autolist_no_dns()}
		{#snippet actions()}<Button size="md" href="/engine/shoes?tab=settings">{m.m_autolist_to_routing_settings()}</Button>{/snippet}
	</Notice>
{:else if state.shoes === 'noRule' && !choosing}
	<Notice tone="warn" text={m.m_autolist_no_rule_text()}>
		{m.m_autolist_no_rule()}
		{#snippet actions()}<Button size="md" href="/autolist?tab=settings">{m.m_autolist_choose()}</Button>{/snippet}
	</Notice>
{/if}
{#if state.problem === 'noBridges'}
	<Notice tone="error" text={m.m_autolist_no_bridges_text()}>{m.m_autolist_no_bridges()}</Notice>
{:else if state.problem}
	<Notice tone="error" text={m.m_autolist_capture_text()}>
		{m.m_autolist_capture()}
		{#snippet actions()}<Button size="md" href="/logs">{m.m_autolist_to_log()}</Button>{/snippet}
	</Notice>
{/if}
