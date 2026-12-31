<!-- Окно выбора сервера ProtonVPN: замер, поиск, страна. Серверов до сотни с лишним — на странице им не место. -->
<script lang="ts">
	import { m } from '$lib/i18n';
	import NodeFlag from '$lib/components/routing/proxy/NodeFlag.svelte';
	import Latency from '$lib/components/routing/proxy/Latency.svelte';
	import { Button, Dropdown, Input, SideDrawer } from '$lib/components/ui';
	import { findServers, loadsKnown, serverCountries, serverPlaceLabel } from './proton';
	import type { ProtonServer } from './protonApi';
	import StateNotice from './StateNotice.svelte';

	interface Props {
		title: string;
		servers: ProtonServer[];
		/** Адрес нынешнего или выбранного сервера. */
		current: string;
		/** Подпись у него вместо действия. */
		currentLabel: string;
		pickLabel: string;
		/** Через что идёт замер. */
		via: string;
		pinging: boolean;
		/** Никто не ответил. */
		silent: boolean;
		/** Выбирать сейчас нельзя: действие в пути. */
		busy: boolean;
		locale: string;
		onping: () => void;
		onpick: (server: ProtonServer) => void;
		onclose: () => void;
	}

	let { title, servers, current, currentLabel, pickLabel, via, pinging, silent, busy, locale, onping, onpick, onclose }: Props = $props();

	let query = $state('');
	let country = $state('');

	const loads = $derived(loadsKnown(servers));
	const shown = $derived(findServers(servers, query, country, locale));
	const countries = $derived([
		{ value: '', label: m.m_freevpn_proton_all_countries() },
		...serverCountries(servers, locale).map((c) => ({ value: c.code, label: c.label })),
	]);
</script>

<SideDrawer open {title} width={640} onClose={onclose}>
	<div class="measure">
		<Button size="md" loading={pinging} disabled={busy} onclick={onping}>{m.m_freevpn_proton_ping()}</Button>
		<p class="kv-desc">{m.m_freevpn_proton_ping_via({ via })}</p>
	</div>
	{#if silent}
		<StateNotice tone="warn" text={m.m_freevpn_proton_silent_text()}>{m.m_freevpn_proton_silent()}</StateNotice>
	{/if}
	<div class="kv-filters">
		<Input label={m.m_freevpn_proton_search()} type="search" bind:value={query} fullWidth />
		<Dropdown label={m.m_freevpn_proton_country()} bind:value={country} options={countries} fullWidth />
	</div>
	{#if shown.length === 0}
		<p class="kv-muted none">{m.m_freevpn_proton_none_found()}</p>
	{:else}
		<table class="kv-table" aria-label={m.m_freevpn_proton_servers()}>
			<thead>
				<tr>
					<th>{m.m_freevpn_server()}</th>
					{#if loads}<th>{m.m_freevpn_proton_load()}</th>{/if}
					<th>{m.m_freevpn_latency()}</th>
					<th class="kv-act"></th>
				</tr>
			</thead>
			<tbody>
				{#each shown as server (server.endpoint)}
					<tr>
						<td class="server">
							<div class="kv-cell">
								<NodeFlag code={server.country || null} size={24} />
								<div class="names">{serverPlaceLabel(server, locale)}<span class="kv-note">{server.name}</span></div>
							</div>
						</td>
						{#if loads}<td class="load"><span class="phone-label kv-muted">{m.m_freevpn_proton_load()}:</span> {server.load} %</td>{/if}
						<td class="ping"><Latency ms={server.pingMs} /></td>
						<td class="kv-act">
							{#if server.endpoint === current}
								<span class="kv-muted">{currentLabel}</span>
							{:else}
								<Button variant="link" disabled={busy} ariaLabel={`${pickLabel}: ${server.name}`} onclick={() => onpick(server)}>{pickLabel}</Button>
							{/if}
						</td>
					</tr>
				{/each}
			</tbody>
		</table>
	{/if}
</SideDrawer>

<style>
	.measure {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 8px 12px;
	}
	.measure p {
		flex: 1 1 260px;
		margin: 0;
	}
	.kv-filters {
		margin-top: 20px;
	}
	.none {
		margin: 16px 0 0;
	}
	.names {
		min-width: 0;
		overflow-wrap: anywhere;
	}
	.load,
	.ping {
		white-space: nowrap;
	}
	.phone-label {
		display: none;
	}
	@media (max-width: 760px) {
		.phone-label {
			display: inline;
		}
		.kv-table tbody tr {
			grid-template-columns: minmax(0, 1fr) auto auto;
			column-gap: 14px;
		}
		.server {
			grid-column: 1 / 3;
		}
		.kv-act {
			grid-column: 3;
			grid-row: 1;
		}
		.load {
			grid-column: 1;
			/* Под названием, а не под флагом. */
			padding-left: 36px;
		}
		.ping {
			grid-column: 2 / 4;
			text-align: right;
		}
	}
</style>
