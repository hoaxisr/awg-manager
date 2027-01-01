<!-- «Созданы в Keenetic» под списком серверов: их ведёт роутер, пока не приняты. Нет таких — раздела нет. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { LoadError } from '$lib/components/layout';
	import TunnelSection from '$lib/components/tunnels/table/TunnelSection.svelte';
	import { Badge, Button } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import AdoptModal from './AdoptModal.svelte';
	import { serverState } from './serverState';
	import { ForeignList } from './state.svelte';
	import type { ForeignServer } from './types';

	const store = new ForeignList();
	/** Сервер в окне подтверждения — каким был при открытии. */
	let adopting = $state.raw<ForeignServer>();
	onMount(() => store.start());

	const list = $derived(store.read.data ?? []);
	const sub = (s: ForeignServer) => [s.ndms, s.subnet, s.awg ? 'AmneziaWG' : 'WireGuard'].filter(Boolean).join(' · ');
</script>

{#if list.length || store.read.error}
	<div class="foreign">
		<TunnelSection title={m.m_awgserver_foreign_title()} description={m.m_awgserver_foreign_hint()}>
			{#if store.read.error}
				<LoadError title={m.m_awgserver_foreign_failed()} error={store.read.error} onretry={() => store.read.reload()} />
			{/if}
			{#if list.length}
				<table class="kv-table" aria-label={m.m_awgserver_foreign_list()}>
					<thead>
						<tr>
							<th>{m.m_awgserver_col_server()}</th>
							<th>{m.m_awgserver_col_state()}</th>
							<th>{m.m_awgserver_col_clients()}</th>
							<th>{m.m_awgserver_port()}</th>
							<th></th>
						</tr>
					</thead>
					<tbody>
						{#each list as s (s.ndms)}
							{@const view = serverState(s.state)}
							<tr>
								<td class="name">{s.name}<small>{sub(s)}</small></td>
								<td class="state"><Badge state={view.badge}>{view.text()}</Badge></td>
								<td class="clients" data-label={m.m_awgserver_col_clients()}>{s.peers}</td>
								<td class="port" data-label={m.m_awgserver_port()}>{s.port ?? '—'}</td>
								<td class="kv-act">
									<Button variant="link" onclick={() => (adopting = s)}>{m.m_awgserver_adopt()}</Button>
								</td>
							</tr>
						{/each}
					</tbody>
				</table>
			{/if}
		</TunnelSection>
	</div>
{/if}
{#if adopting}
	<AdoptModal server={adopting} onclose={() => (adopting = undefined)} />
{/if}

<style>
	.foreign {
		margin-top: 24px;
	}

	.name {
		overflow-wrap: anywhere;
	}

	small {
		display: block;
		font-size: 12px;
		color: var(--color-text-muted);
	}

	/* Та же граница, на которой .kv-table складывается в блоки. */
	@media (max-width: 760px) {
		tr {
			grid-template-columns: auto minmax(0, 1fr) auto;
			grid-template-areas:
				'name name state'
				'clients port port'
				'act act act';
		}

		.name {
			grid-area: name;
		}

		.state {
			grid-area: state;
		}

		.clients {
			grid-area: clients;
		}

		.port {
			grid-area: port;
		}

		.kv-act {
			grid-area: act;
			justify-self: start;
		}

		td[data-label] {
			font-size: 12px;
			color: var(--color-text-secondary);
		}

		td[data-label]::before {
			content: attr(data-label) ' ';
		}
	}
</style>
