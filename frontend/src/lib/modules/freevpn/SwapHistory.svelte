<!-- «Смены сервера»: последние смены подключения и чем каждая кончилась. -->
<script lang="ts">
	import { m } from '$lib/i18n';
	import { SideDrawer, StatusDot } from '$lib/components/ui';
	import type { AutoswapRow } from './api';
	import { historyRows, type Place } from './history';

	interface Props {
		auto: AutoswapRow;
		/** Нынешний сервер подключения. */
		colo: string;
		endpoint: string;
		/** Проверка стоит. */
		unchecked: boolean;
		locale: string;
		onclose: () => void;
	}

	let { auto, colo, endpoint, unchecked, locale, onclose }: Props = $props();

	const rows = $derived(historyRows(auto, { colo, endpoint, unchecked }, locale));
</script>

{#snippet server(place: Place)}
	<span class:kv-muted={place.address}>{place.text}</span>
{/snippet}

<SideDrawer open title={m.m_freevpn_swaps()} width={640} onClose={onclose}>
	<table class="kv-table" aria-label={m.m_freevpn_swaps()}>
		<thead>
			<tr>
				<th>{m.m_freevpn_swap_when()}</th>
				<th>{m.m_freevpn_server()}</th>
				<th>{m.m_freevpn_swap_why()}</th>
				<th>{m.m_freevpn_swap_outcome()}</th>
			</tr>
		</thead>
		<tbody>
			{#each rows as row, i (i)}
				<tr>
					<td>{row.when}</td>
					<td>
						{#if row.from}{@render server(row.from)}{:else}—{/if}
						{#if row.to}<span class="arrow">→</span> {@render server(row.to)}{/if}
					</td>
					<td>
						{row.why}
						{#if row.newKey}<div class="kv-muted">{m.m_freevpn_swap_new_key()}</div>{/if}
					</td>
					<td>
						<div class="outcome">
							{#if row.outcome.dot}<StatusDot variant={row.outcome.dot} />{/if}
							{row.outcome.text}
						</div>
					</td>
				</tr>
			{/each}
		</tbody>
	</table>
	{#if auto.total > auto.swaps.length}
		<p class="kv-muted">{m.m_freevpn_swaps_shown({ shown: auto.swaps.length, total: auto.total })}</p>
	{/if}
</SideDrawer>

<style>
	.kv-table {
		margin-top: 0;
	}
	/* «Франкфурт → Хельсинки» — в одну строку. */
	th:nth-child(1) {
		width: 19%;
	}
	th:nth-child(2) {
		width: 33%;
	}
	th:nth-child(4) {
		width: 26%;
	}
	.kv-table td {
		vertical-align: top;
	}
	td span {
		overflow-wrap: anywhere;
	}
	.arrow {
		color: var(--color-text-muted);
	}
	.outcome {
		display: flex;
		align-items: baseline;
		gap: 8px;
	}
	p {
		margin: 12px 0 0;
	}
</style>
