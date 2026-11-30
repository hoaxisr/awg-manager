<script lang="ts">
	import { m } from '$lib/i18n';
	import type { FircTunnel } from '$lib/types/firc';
	import FircResourceCard from './FircResourceCard.svelte';

	interface Props {
		tunnels: FircTunnel[];
		searchActive: boolean;
		isSubscriptionTunnel: (tun: FircTunnel) => boolean;
	}

	let { tunnels, searchActive, isSubscriptionTunnel }: Props = $props();
</script>

<div class="tunnel-table-wrap">
	<table class="tunnel-data-table singbox-tunnel-table firc-tunnel-table">
		<colgroup>
			<col class="col-toggle" />
			<col class="col-delay" />
			<col class="col-name" />
			<col class="col-protocol" />
			<col class="col-run" />
			<col class="col-traffic" />
			<col class="col-ping" />
			<col class="col-actions" />
		</colgroup>
		<thead>
			<tr>
				<th class="col-toggle"></th>
				<th>Delay</th>
				<th>{m.tunnels_awg_col_tunnel()}</th>
				<th>{m.singbox_tabs_col_protocol()}</th>
				<th>{m.singbox_tabs_col_process()}</th>
				<th>{m.tunnels_awg_col_traffic()}</th>
				<th>Ping</th>
				<th class="col-actions">{m.tunnels_awg_col_actions()}</th>
			</tr>
		</thead>
		<tbody>
			{#each tunnels as tun, i (tun.id)}
				<FircResourceCard
					kind={isSubscriptionTunnel(tun) ? 'subscription' : 'proxy'}
					tunnel={tun}
					layout="list"
					renderMode="table"
					autoDelayCheckNonce={1}
					autoDelayCheckDelayMs={i * 180}
				/>
			{/each}
			{#if tunnels.length === 0 && searchActive}
				<tr class="tunnel-empty-row">
					<td colspan="8">{m.firc_search_empty()}</td>
				</tr>
			{/if}
		</tbody>
	</table>
</div>

<style>
	/* До пяти кнопок действий (у остальных таблиц три) — общие 92px их режут;
	   колонки настроены так, чтобы col-name тянулась по оставшейся ширине. */
	.firc-tunnel-table {
		--tunnel-list-col-toggle: 52px;
		--tunnel-list-col-delay: 74px;
		--tunnel-list-col-meta-a: 136px;
		--tunnel-list-col-meta-b: 78px;
		--tunnel-list-col-traffic: 126px;
		--tunnel-list-col-ping: 78px;
		--tunnel-list-col-actions: 156px;
	}
</style>
