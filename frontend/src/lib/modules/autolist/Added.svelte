<!-- Закладка «Добавленные»: сайты, которые идут через выход. -->
<script lang="ts">
	import { EmptyState } from '$lib/components/layout';
	import { focusRow } from '$lib/components/routing/focusRow';
	import Notice from '$lib/components/routing/Notice.svelte';
	import SectionBar from '$lib/components/routing/SectionBar.svelte';
	import { Button, Input } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { formatWhen } from '$lib/utils/format';
	import { siteText } from '$lib/utils/hostName';
	import { Request } from '$lib/utils/request.svelte';
	import { serverNow } from '$lib/utils/serverClock';
	import { removeSites, type Lists } from './api';
	import More, { PART } from './More.svelte';
	import type { AutolistPage } from './state.svelte';
	import { refusal, through } from './words';

	let { page, sites }: { page: AutolistPage; sites: Lists['added'] } = $props();

	const request = new Request();
	let query = $state('');
	let shown = $state(PART);

	const rows = $derived.by(() => {
		const q = query.trim().toLowerCase();
		return sites.map((s) => ({ ...s, name: siteText(s.domain) })).filter((s) => s.domain.includes(q) || s.name.includes(q));
	});
	const exit = $derived(through(page.exit));
	/** При «Добавлять сразу» модуль прячет удалённое, иначе оно вернулось бы само. */
	const text = $derived(page.state.data?.mode === 'add' ? m.m_autolist_added_desc_hides({ exit }) : m.m_autolist_added_desc({ exit }));

	async function remove(domain: string, i: number) {
		if (await request.run(() => page.act(() => removeSites([domain])))) void focusRow('autolist-added', i);
	}
</script>

{#if sites.length === 0}
	<EmptyState title={m.m_autolist_added_none()} description={m.m_autolist_added_none_desc()} />
{:else}
	<div id="autolist-added">
		<SectionBar {text}>
			<div class="find"><Input type="search" ariaLabel={m.m_autolist_find()} placeholder={m.m_autolist_find()} bind:value={query} fullWidth /></div>
		</SectionBar>
		{#if request.error}<div class="refused"><Notice tone="error">{refusal(m.m_autolist_remove_failed(), request.error, 'hidden')}</Notice></div>{/if}
		{#if rows.length}
			<table class="kv-table added">
				<thead>
					<tr><th>{m.m_autolist_site()}</th><th>{m.m_autolist_when()}</th><th>{m.m_autolist_how()}</th><th></th></tr>
				</thead>
				<tbody>
					{#each rows.slice(0, shown) as r, i (r.domain)}
						<tr data-row>
							<td class="nm">{r.name}</td>
							<td class="when">{formatWhen(r.at, serverNow())}</td>
							<td class="how">{r.auto ? m.m_autolist_how_auto() : m.m_autolist_how_hand()}</td>
							<td class="kv-act act"><Button variant="link-danger" disabled={request.busy} ariaLabel={m.m_autolist_remove_site({ site: r.name })} onclick={() => void remove(r.domain, i)}>{m.common_delete()}</Button></td>
						</tr>
					{/each}
				</tbody>
			</table>
			<More total={rows.length} bind:shown />
		{:else}
			<p class="kv-muted">{m.common_nothing_found()}</p>
		{/if}
	</div>
{/if}

<style>
	.added {
		margin-top: 0;
	}

	.refused {
		margin-bottom: 12px;
	}

	.find {
		width: 280px;
	}

	td.nm {
		overflow-wrap: anywhere;
	}

	@media (max-width: 760px) {
		.find {
			width: 100%;
		}

		.added tbody tr {
			grid-template: 'nm act' auto 'when act' auto / minmax(0, 1fr) auto;
		}

		td.nm {
			grid-area: nm;
		}

		td.when {
			grid-area: when;
			font-size: 13px;
			color: var(--color-text-muted);
		}

		td.how {
			display: none;
		}

		td.act {
			grid-area: act;
		}
	}
</style>
