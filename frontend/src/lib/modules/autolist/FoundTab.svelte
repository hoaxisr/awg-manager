<!-- Закладка «Найденные»: сами сайты, а без них — почему пусто; ниже — устройства со своим DNS. -->
<script lang="ts">
	import { EmptyState } from '$lib/components/layout';
	import Notice from '$lib/components/routing/Notice.svelte';
	import { m } from '$lib/i18n';
	import type { State } from './api';
	import Found from './Found.svelte';
	import OwnDns from './OwnDns.svelte';
	import type { AutolistPage } from './state.svelte';
	import { through } from './words';

	let { page, state }: { page: AutolistPage; state: State } = $props();

	const exit = $derived(through(page.exit));
	const empty = $derived.by(() => {
		if (!state.enabled)
			return { title: m.m_autolist_off_title(), text: state.added > 0 && state.shoes === 'ready' ? m.m_autolist_off_text({ exit }) : m.m_autolist_off_text_none() };
		if (state.shoes === 'waiting') return { title: m.m_autolist_none_title(), text: m.m_autolist_none_waiting() };
		if (state.shoes !== 'ready' || state.problem) return { title: m.m_autolist_none_title(), text: m.m_autolist_none_trouble() };
		return { title: m.m_autolist_nothing_title(), text: m.m_autolist_nothing_text({ exit }) };
	});
</script>

{#if state.enabled && state.mode === 'add' && state.addedLastHour >= state.limit}
	<Notice text={m.m_autolist_limit_text()}>{m.m_autolist_limit({ count: state.addedLastHour })}</Notice>
{/if}
{#if state.found.length}
	<Found {page} sites={state.found} />
{:else}
	<EmptyState title={empty.title} description={empty.text} />
{/if}
<OwnDns rows={state.ownDns} />
