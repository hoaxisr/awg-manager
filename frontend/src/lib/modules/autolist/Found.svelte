<!-- Закладка «Найденные»: сайты, которые не открылись напрямую, и что с ними сделать. -->
<script lang="ts">
	import { focusRow } from '$lib/components/routing/focusRow';
	import Notice from '$lib/components/routing/Notice.svelte';
	import SectionBar from '$lib/components/routing/SectionBar.svelte';
	import { Button, Checkbox, StatusDot } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { serverNow } from '$lib/utils/serverClock';
	import { formatRelativeTime } from '$lib/utils/format';
	import { siteText } from '$lib/utils/hostName';
	import { Request } from '$lib/utils/request.svelte';
	import { addSites, hideSites, type Site } from './api';
	import More, { PART } from './More.svelte';
	import SiteDrawer from './SiteDrawer.svelte';
	import type { AutolistPage } from './state.svelte';
	import { causeText, deviceText, refusal, secondsText, through } from './words';

	let { page, sites }: { page: AutolistPage; sites: Site[] } = $props();

	const request = new Request();
	let shown = $state(PART);
	let marked = $state.raw<string[]>([]);
	let opened = $state<string | null>(null);
	let failed = $state<'add' | 'hide'>('add');

	const exit = $derived(through(page.exit));
	const column = $derived(page.exit ?? m.m_autolist_exit_column());
	/** Отмеченные, которые ещё в списке. */
	const picked = $derived(sites.filter((s) => marked.includes(s.domain)).map((s) => s.domain));
	const all = $derived(picked.length === sites.length);
	const site = $derived(sites.find((s) => s.domain === opened));
	const error = $derived(
		request.error === null ? null : failed === 'add' ? refusal(m.m_autolist_add_failed(), request.error, 'added') : refusal(m.m_autolist_hide_failed(), request.error, 'hidden'),
	);

	const mark = (domain: string, on: boolean) => (marked = on ? [...picked, domain] : picked.filter((x) => x !== domain));
	const markAll = (on: boolean) => (marked = on ? sites.map((s) => s.domain) : []);

	async function act(kind: typeof failed, domains: string[]) {
		failed = kind;
		const at = sites.findIndex((s) => s.domain === domains[0]);
		if (!(await request.run(() => page.act(() => (kind === 'add' ? addSites : hideSites)(domains))))) return;
		if (domains.includes(opened ?? '')) opened = null;
		void focusRow('autolist-found', at);
	}
</script>

<div id="autolist-found">
	<div class="barbox">
		<SectionBar text={m.m_autolist_found_desc({ exit })}>
			{#if picked.length}
				<span class="all"><Button variant="link" onclick={() => markAll(!all)}>{all ? m.m_autolist_unselect() : m.m_autolist_select_all()}</Button></span>
				<Button size="md" disabled={request.busy} onclick={() => void act('hide', picked)}>{m.common_hide()}</Button>
				<Button size="md" variant="primary" loading={request.busy} onclick={() => void act('add', picked)}>{m.m_autolist_add_count({ count: picked.length })}</Button>
			{/if}
		</SectionBar>
	</div>
	{#if error && !site}<div class="refused"><Notice tone="error">{error}</Notice></div>{/if}
	<table class="kv-table found">
		<thead>
			<tr>
				<th class="pick"><Checkbox label={m.m_autolist_select_all()} hideLabel checked={all} onchange={markAll} /></th>
				<th>{m.m_autolist_site()}</th>
				<th>{m.m_autolist_what()}</th>
				<th class="who">{m.m_autolist_device()}</th>
				<th class="dir">{m.m_autolist_directly()}</th>
				<th class="via">{column}</th>
				<th></th>
			</tr>
		</thead>
		<tbody>
			{#each sites.slice(0, shown) as s (s.domain)}
				{@const name = siteText(s.domain)}
				<tr data-row>
					<td class="pick"><Checkbox label={name} hideLabel checked={picked.includes(s.domain)} onchange={(on) => mark(s.domain, on)} /></td>
					<td class="nm"><Button variant="link" onclick={() => (opened = s.domain)}>{name}</Button><span class="kv-note">{formatRelativeTime(new Date(s.last * 1000), serverNow())}</span></td>
					<td class="why">{causeText(s)}</td>
					<td class="who">
						{#if s.devices.length}{deviceText(s.devices[0])}{/if}{#if s.devices.length > 1}<span class="kv-note">{m.m_autolist_more_devices({ count: s.devices.length - 1 })}</span>{/if}
					</td>
					<td class="dir"><span class="st"><StatusDot variant="error" />{m.m_autolist_did_not_open()}</span></td>
					<td class="via"><span class="st"><StatusDot variant="success" /><span><span class="lbl">{m.m_autolist_through({ exit })}{' '}</span>{secondsText(s.exitMs)}</span></span></td>
					<td class="kv-act act">
						<span class="links">
							<Button variant="link" disabled={request.busy} ariaLabel={m.m_autolist_add_site({ site: name })} onclick={() => void act('add', [s.domain])}>{m.common_add()}</Button>
							<Button variant="link" disabled={request.busy} ariaLabel={m.m_autolist_hide_site({ site: name })} onclick={() => void act('hide', [s.domain])}>{m.common_hide()}</Button>
						</span>
					</td>
				</tr>
			{/each}
		</tbody>
	</table>
	<More total={sites.length} bind:shown />
</div>

{#if site}
	<SiteDrawer {site} {exit} {column} busy={request.busy} {error} onact={(kind) => void act(kind, [site.domain])} onclose={() => (opened = null)} />
{/if}

<style>
	.found {
		margin-top: 0;
	}

	.refused {
		margin-bottom: 12px;
	}

	/* Кнопки выбора таблицу не сдвигают. */
	.barbox :global(.bar) {
		min-height: 32px;
	}

	.all {
		display: none;
	}

	th.pick,
	td.pick {
		width: 1%;
		padding-right: 0;
	}

	td.nm {
		min-width: 150px;
		overflow-wrap: anywhere;
	}

	td.nm :global(.kv-link) {
		text-align: left;
	}

	.st {
		display: inline-flex;
		align-items: center;
		gap: 8px;
		white-space: nowrap;
	}

	.lbl {
		display: none;
	}

	.links {
		display: inline-flex;
		gap: 16px;
	}

	/* Рядом с меню семи столбцам тесно: «напрямую» повторяет причину. */
	@media (min-width: 761px) and (max-width: 1160px) {
		.dir {
			display: none;
		}
	}

	@media (max-width: 760px) {
		.found tbody tr {
			grid-template: 'pick nm' auto 'pick why' auto 'pick who' auto 'pick via' auto 'pick act' auto / 28px minmax(0, 1fr);
			row-gap: 4px;
			padding: 12px 0;
		}

		td.pick {
			grid-area: pick;
			align-self: start;
			width: auto;
		}

		td.nm {
			grid-area: nm;
		}

		td.why {
			grid-area: why;
		}

		td.who {
			grid-area: who;
			color: var(--color-text-muted);
		}

		td.who .kv-note {
			display: inline;
			margin-left: 4px;
			font-size: inherit;
		}

		td.via {
			grid-area: via;
		}

		td.dir {
			display: none;
		}

		.lbl {
			display: inline;
		}

		.all {
			display: block;
			flex: 1 1 100% !important;
		}

		.st {
			white-space: normal;
		}

		td.act {
			grid-area: act;
			text-align: left;
		}

		.links {
			gap: 24px;
		}
	}
</style>
