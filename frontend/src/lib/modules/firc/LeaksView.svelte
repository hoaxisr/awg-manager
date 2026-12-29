<!-- «Мимо туннеля»: пятиминутная проверка и что она нашла. -->
<script lang="ts">
	import { untrack, type Snippet } from 'svelte';
	import Notice from '$lib/components/routing/Notice.svelte';
	import { LoadError, LoadingSpinner } from '$lib/components/layout';
	import { Button, Dropdown, RowMenu, RowMenuItem } from '$lib/components/ui';
	import EntityIcon from '$lib/components/ui/EntityIcon.svelte';
	import Plate from '$lib/components/ui/Plate.svelte';
	import { m } from '$lib/i18n';
	import { clockText, secondsUntil } from '$lib/utils/countdown.svelte';
	import { formatHourMinute } from '$lib/utils/format';
	import type { CaptureStore } from './capture.svelte';
	import { errorView } from './errors';
	import type { EventsStore } from './events.svelte';
	import type { Group, Hosts } from './groupTypes';
	import { deviceOptions, leakRows } from './journalRows';
	import JournalBar from './JournalBar.svelte';

	interface Props {
		switcher: Snippet;
		store: CaptureStore;
		events: EventsStore;
		groups: Group[];
		hosts: Hosts;
		readonly: boolean;
	}

	let { switcher, store, events, groups, hosts, readonly }: Props = $props();

	$effect(() =>
		untrack(() => {
			const stops = [store.start(), events.start()];
			return () => stops.forEach((stop) => stop());
		}),
	);

	const time = secondsUntil(() => store.until);
	/** Конец проверки, по которому уже перечитано. */
	let seen = 0;
	// Отсчёт дошёл до нуля — это повод прочитать итог, один раз на проверку.
	$effect(() => {
		const end = store.state?.endsAt ?? 0;
		if (!store.state?.running || time.left > 0 || seen === end) return;
		seen = end;
		untrack(() => void Promise.all([store.load(), events.load()]));
	});

	let device = $state('');
	const devices = $derived(deviceOptions(hosts));
	const check = $derived(store.state);
	const all = $derived(check ? leakRows(events.events, check, groups, hosts) : []);
	const rows = $derived.by(() => {
		const addresses = devices.find((d) => d.value === device)?.addresses;
		return addresses ? all.filter((r) => addresses.includes(r.client)) : all;
	});
	const refusal = $derived(store.actionError === null ? null : errorView(store.actionError));
</script>

<JournalBar {switcher} />
{#if store.error}
	<LoadError title={m.m_firc_jr_capture_load()} error={store.error} onretry={store.load} />
{/if}
{#if events.error}
	<LoadError title={m.logs_load_error()} error={events.error} onretry={events.load} />
{/if}
{#if refusal}
	<Notice tone={refusal.tone} details={refusal.details}>{refusal.text}</Notice>
{/if}

{#if !check}
	{#if !store.error}<LoadingSpinner />{/if}
{:else}
	<section>
		<h2 class="kv-title">{m.m_firc_jr_leaks_title()}</h2>
		<p class="kv-muted">{m.m_firc_jr_leaks_desc()}</p>
		<div class="ctl">
			<div class="pick">
				<Dropdown
					ariaLabel={m.m_firc_jr_device()}
					bind:value={device}
					options={[{ value: '', label: m.m_firc_jr_all_devices() }, ...devices]}
					fullWidth
				/>
			</div>
			{#if check.running}
				<span role="status">{m.m_firc_jr_running({ time: clockText(time.left) })}</span>
				{#if !readonly}
					{#if store.ours}
						<Button size="md" disabled={store.pending.has('run')} onclick={() => void store.stop()}>{m.m_firc_jr_stop()}</Button>
					{:else}
						<span class="kv-muted">{m.m_firc_jr_elsewhere()}</span>
					{/if}
				{/if}
			{:else if !readonly}
				<Button size="md" variant="primary" disabled={store.pending.has('run')} onclick={() => void store.run()}>{m.m_firc_jr_start()}</Button>
			{/if}
		</div>
	</section>

	{#if !check.running && check.last?.ended === 'failed'}
		<Notice tone="warn">{m.m_firc_jr_failed()}</Notice>
	{/if}

	{#if check.running || check.last}
		<h2 class="kv-title found">
			{check.running
				? m.m_firc_jr_now()
				: m.m_firc_jr_previous({ time: formatHourMinute(new Date(check.last!.startedAt * 1000)) })}
		</h2>
		{#if !check.running}
			<!-- Оговорки проверки — словами `fircd`. -->
			{#each check.last!.summary as line, i (i)}<p class="kv-muted">{line}</p>{/each}
		{/if}
		{#if !rows.length}
			<Plate>{check.running ? m.m_firc_jr_leaks_waiting() : m.m_firc_jr_leaks_none()}</Plate>
		{:else}
			<table class="kv-table leaks">
				<thead>
					<tr>
						<th>{m.m_firc_un_site()}</th>
						<th class="kv-num num">{m.m_firc_jr_tries()}</th>
						<th>{m.m_firc_jr_should()}</th>
						<th>{m.m_firc_jr_device_col()}</th>
						<th></th>
					</tr>
				</thead>
				<tbody>
					{#each rows as row (row.key)}
						<tr>
							<td class="nm">
								<span class="kv-cell">
									<EntityIcon name={row.icon} size={28} />
									<span><b>{row.name}</b><small class="kv-note">{row.address}</small></span>
								</span>
							</td>
							<td class="kv-num num">{row.tries}</td>
							<td class="to">
								{#if row.group}<a href="/engine/firc/groups/{row.group.id}">{row.group.name}</a>{:else}—{/if}
							</td>
							<td class="who">{row.who}</td>
							<td class="kv-act act">
								{#if !readonly && row.rule}
									<RowMenu ariaLabel={m.m_firc_un_actions({ site: row.name })}>
										{#snippet menu(close: () => void)}
											<RowMenuItem {close} disabled={store.pending.has(row.key)} onclick={() => void store.add(row.key, row.group!.id, row.rule!)}>
												{m.m_firc_jr_add_address({ group: row.group!.name })}
											</RowMenuItem>
										{/snippet}
									</RowMenu>
								{/if}
							</td>
						</tr>
					{/each}
				</tbody>
			</table>
		{/if}
	{/if}
{/if}

<style>
	section {
		padding: 16px;
		border: 1px solid var(--color-border);
		border-radius: var(--radius);
		background: var(--color-bg-secondary);
	}

	section p {
		margin: 4px 0 12px;
	}

	.ctl {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: 10px 14px;
	}

	.pick {
		width: 180px;
	}

	.found {
		margin: 22px 0 4px;
	}

	@media (max-width: 760px) {
		.pick {
			width: 100%;
		}

		.leaks tr {
			grid-template: 'nm num act' auto 'to who act' auto / minmax(0, 1fr) auto auto;
		}

		.nm {
			grid-area: nm;
		}

		.num {
			grid-area: num;
		}

		.to {
			grid-area: to;
		}

		.who {
			grid-area: who;
		}

		.act {
			grid-area: act;
			/* Без меню колонка держится: числа строк стоят в столбик. */
			min-width: 28px;
		}
	}
</style>
