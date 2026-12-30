<!-- «Запросы сайтов»: что и сколько спрашивали за сутки и куда это идёт. -->
<script lang="ts">
	import { untrack, type Snippet } from 'svelte';
	import Notice from '$lib/components/routing/Notice.svelte';
	import { LoadError, LoadingSpinner } from '$lib/components/layout';
	import { Button, Dropdown, Input, RowMenu, RowMenuItem } from '$lib/components/ui';
	import EntityIcon from '$lib/components/ui/EntityIcon.svelte';
	import Plate from '$lib/components/ui/Plate.svelte';
	import { locale, m } from '$lib/i18n';
	import { formatHourMinute, formatRelativeTime } from '$lib/utils/format';
	import { MOST, type DnsStatsStore } from './dnsStats.svelte';
	import { errorView } from './errors';
	import type { Group, Hosts } from './groupTypes';
	import { addTargets, deviceOptions, siteRow } from './journalRows';
	import JournalBar from './JournalBar.svelte';

	interface Props {
		switcher: Snippet;
		store: DnsStatsStore;
		groups: Group[];
		hosts: Hosts;
		readonly: boolean;
	}

	let { switcher, store, groups, hosts, readonly }: Props = $props();

	$effect(() => untrack(() => store.start()));

	const devices = $derived(deviceOptions(hosts));
	const chosen = $derived(devices.find((d) => d.addresses.join() === store.device.join())?.value ?? '');
	const res = $derived(store.res);
	const rows = $derived(res?.rows.map((r) => siteRow(r, groups, hosts)) ?? []);
	const targets = $derived(addTargets(groups));
	const refusal = $derived(store.actionError === null ? null : errorView(store.actionError));
	let search = $state(untrack(() => store.q));

	const summary = $derived.by(() => {
		if (!res) return '';
		const n = (v: number) => v.toLocaleString(locale.current);
		const counts = { queries: n(res.queries), domains: n(res.domains), blocked: n(res.blocked) };
		// После перезапуска суток ещё не набралось.
		return res.now - res.since < res.window
			? m.m_firc_jr_summary_since({ since: formatHourMinute(new Date(res.since * 1000)), ...counts })
			: m.m_firc_jr_summary_day(counts);
	});

	function submit(e: SubmitEvent) {
		e.preventDefault();
		void store.filter({ q: search.trim() });
	}
</script>

{#snippet filters()}
	<Dropdown
		ariaLabel={m.m_firc_jr_device()}
		value={chosen}
		options={[{ value: '', label: m.m_firc_jr_all_devices() }, ...devices]}
		onchange={(value) => void store.filter({ device: devices.find((d) => d.value === value)?.addresses ?? [] })}
		fullWidth
	/>
	<form onsubmit={submit}>
		<Input
			type="search"
			ariaLabel={m.m_firc_jr_find_site()}
			placeholder={m.m_firc_jr_find_site()}
			bind:value={search}
			oninput={(v) => v === '' && store.q !== '' && void store.filter({ q: '' })}
			fullWidth
		/>
	</form>
{/snippet}

<JournalBar {switcher} children={res?.enabled ? filters : undefined} />
{#if store.error}
	<LoadError title={m.m_firc_jr_stats_load()} error={store.error} onretry={store.load} />
{/if}
{#if refusal}
	<Notice tone={refusal.tone} details={refusal.details}>{refusal.text}</Notice>
{/if}
{#if store.probed}
	<p class="kv-muted" role="status">{m.m_firc_jr_probed({ site: store.probed })}</p>
{/if}

{#if !res}
	{#if !store.error}<LoadingSpinner />{/if}
{:else if !res.enabled}
	<Plate>{m.m_firc_jr_stats_off()} <a href="/engine/firc?tab=settings">{m.m_firc_tab_settings()}</a></Plate>
{:else}
	<p class="kv-muted sum">{summary}</p>
	{#if !rows.length}
		<Plate>{store.q || store.device.length ? m.logs_not_found() : m.m_firc_jr_stats_none()}</Plate>
	{:else}
		<table class="kv-table sites">
			<thead>
				<tr>
					<th>{m.m_firc_un_site()}</th>
					<th class="kv-num num">{m.m_firc_jr_queries()}</th>
					<th>{m.m_firc_jr_goes()}</th>
					<th>{m.m_firc_jr_asks()}</th>
					<th>{m.m_firc_jr_last()}</th>
					<th></th>
				</tr>
			</thead>
			<tbody>
				{#each rows as row (row.name)}
					{@const busy = store.pending.has(row.name)}
					<tr>
						<td class="nm">
							<span class="kv-cell"><EntityIcon name={row.icon} size={28} /><b>{row.name}</b></span>
						</td>
						<td class="kv-num num">{row.queries.toLocaleString(locale.current)}</td>
						<td class="to">
							{#if !row.owner}
								<span class="kv-muted">{m.m_firc_jr_direct()}</span>
							{:else if row.owner.blocked}
								<span class="blocked">{m.m_firc_jr_blocked_site()}</span>
							{:else}
								<a href="/engine/firc/groups/{row.owner.id}">{row.owner.name || m.m_firc_group_unnamed()}</a>
							{/if}
						</td>
						<td class="hide">{row.who}</td>
						<td class="hide when">{formatRelativeTime(new Date(row.last * 1000), res.now * 1000)}</td>
						<td class="kv-act act">
							{#if !readonly && (!row.owner || (!row.owner.blocked && targets.block))}
								<RowMenu ariaLabel={m.m_firc_un_actions({ site: row.name })}>
									{#snippet menu(close: () => void)}
										{#if !row.owner}
											{#each targets.routed as group (group.id)}
												<RowMenuItem {close} disabled={busy} onclick={() => void store.addSite(row.name, group.id, 'namespace')}>
													{m.m_firc_un_add_to({ group: group.name })}
												</RowMenuItem>
											{/each}
										{/if}
										{#if targets.block}
											<RowMenuItem {close} disabled={busy} onclick={() => void store.addSite(row.name, targets.block!, 'domain')}>
												{m.m_firc_jr_block()}
											</RowMenuItem>
										{/if}
										{#if !row.owner}
											<RowMenuItem {close} disabled={busy} onclick={() => void store.probe(row.name)}>{m.m_firc_jr_probe()}</RowMenuItem>
										{/if}
									{/snippet}
								</RowMenu>
							{/if}
						</td>
					</tr>
				{/each}
			</tbody>
		</table>
		{#if res.matched > res.rows.length && store.limit < MOST}
			<div class="kv-links"><Button variant="link" onclick={() => void store.more()}>{m.common_show_more()}</Button></div>
		{/if}
	{/if}
{/if}

<style>
	.sum {
		margin: 0;
	}

	.blocked {
		color: var(--color-error);
	}

	.when {
		white-space: nowrap;
	}

	/* Длинное имя сайта не отнимает место у остальных колонок. */
	@media (min-width: 761px) {
		.nm {
			width: 32%;
			overflow-wrap: anywhere;
		}
	}

	@media (max-width: 760px) {
		.sites tr {
			grid-template: 'nm num act' auto 'to to act' auto / minmax(0, 1fr) auto auto;
		}

		.nm {
			grid-area: nm;
		}

		.num {
			grid-area: num;
		}

		.to {
			grid-area: to;
			padding-left: 40px !important;
		}

		.act {
			grid-area: act;
			/* Без меню колонка держится: числа строк стоят в столбик. */
			min-width: 28px;
		}

		.hide {
			display: none;
		}
	}
</style>
