<!-- «Не предлагать»: домены, которые не ищутся и не добавляются; сюда же уходит скрытое. -->
<script lang="ts">
	import CardRow from '$lib/components/routing/CardRow.svelte';
	import { focusRow } from '$lib/components/routing/focusRow';
	import Notice from '$lib/components/routing/Notice.svelte';
	import PageCard from '$lib/components/routing/PageCard.svelte';
	import { Button, Input } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { formatWhen } from '$lib/utils/format';
	import { siteName, siteText } from '$lib/utils/hostName';
	import { Request } from '$lib/utils/request.svelte';
	import { serverNow } from '$lib/utils/serverClock';
	import { hideSites, unhideSites, type Lists } from './api';
	import More, { PART } from './More.svelte';
	import type { AutolistPage } from './state.svelte';
	import { refusal } from './words';

	let { page, sites }: { page: AutolistPage; sites: Lists['hidden'] } = $props();

	const adding = new Request();
	const removing = new Request();
	let typed = $state('');
	/** Набранное — не домен: так сказать, только когда его просят добавить. */
	let wrong = $state(false);
	let shown = $state(PART);

	const error = $derived(
		wrong ? m.m_autolist_bad_domain({ domain: typed.trim() }) : adding.error !== null ? refusal(m.m_autolist_hide_failed(), adding.error, 'hidden') : undefined,
	);

	async function add(e: SubmitEvent) {
		e.preventDefault();
		if (!typed.trim()) return;
		const domain = siteName(typed.trim());
		wrong = domain === null;
		if (domain !== null && (await adding.run(() => page.act(() => hideSites([domain], true))))) typed = '';
	}

	async function remove(domain: string, i: number) {
		if (await removing.run(() => page.act(() => unhideSites([domain])))) void focusRow('autolist-hidden', i);
	}

	function edit() {
		wrong = false;
		adding.error = null;
	}
</script>

<div id="autolist-hidden">
	<PageCard id="autolist-hidden" title={m.m_autolist_hidden()} desc={m.m_autolist_hidden_desc()}>
		<div class="rows">
			{#each sites.slice(0, shown) as s, i (s.domain)}
				{@const name = siteText(s.domain)}
				<div data-row>
					<CardRow title={name} note={s.byHand ? m.m_autolist_by_hand() : m.m_autolist_hidden_on({ when: formatWhen(s.at, serverNow()) })}>
						<Button variant="link-danger" disabled={removing.busy} ariaLabel={m.m_autolist_unhide_site({ site: name })} onclick={() => void remove(s.domain, i)}>{m.m_autolist_unhide()}</Button>
					</CardRow>
				</div>
			{/each}
		</div>
		<More total={sites.length} bind:shown />
		{#if removing.error}<Notice tone="error">{refusal(m.m_autolist_unhide_failed(), removing.error, 'hidden')}</Notice>{/if}
		<form class="new" onsubmit={add} data-add>
			<Input label={m.m_autolist_domain()} placeholder="example.com" bind:value={typed} {error} oninput={edit} fullWidth />
			<Button size="md" type="submit" loading={adding.busy}>{m.common_add()}</Button>
		</form>
	</PageCard>
</div>

<style>
	.rows {
		margin-top: 8px;
	}

	.new {
		display: grid;
		grid-template-columns: minmax(0, 1fr) auto;
		align-items: start;
		gap: 10px;
		margin-top: 18px;
	}

	.new > :global(.btn) {
		margin-top: 13px;
	}
</style>
