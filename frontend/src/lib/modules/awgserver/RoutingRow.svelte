<!-- «Маршрутизация клиентов» (Т1): под правилами ли клиенты этого сервера. -->
<script lang="ts">
	import { Button } from '$lib/components/ui';
	import Plate from '$lib/components/ui/Plate.svelte';
	import { m } from '$lib/i18n';
	import { modules } from '$lib/stores/modules';
	import { routingOf } from './routing';
	import type { ServerView } from './types';

	let { server, routerDns }: { server: ServerView; routerDns?: string } = $props();

	const routing = $derived(routingOf($modules.data, server, routerDns));
	const names = (list: string[]) => list.map((n) => `«${n}»`).join(', ');

	const view = $derived.by((): { title: string; text?: string; action?: string } => {
		switch (routing.kind) {
			case 'unknown':
				return { title: m.m_awgserver_routing_unknown() };
			case 'off':
				return { title: m.m_awgserver_routing_off(), text: m.m_awgserver_routing_off_text(), action: m.m_awgserver_routing_off_open() };
			case 'rules':
				return { title: m.m_awgserver_routing_rules(), text: m.m_awgserver_routing_rules_text(), action: m.m_awgserver_routing_open() };
			case 'bypass': {
				const { server: dns, clients } = routing;
				const own = dns.length ? m.m_awgserver_routing_bypass_server({ dns: dns.join(', ') }) : undefined;
				const whom = clients.length ? m.m_awgserver_routing_bypass_clients({ names: names(clients) }) : undefined;
				return {
					title: m.m_awgserver_routing_bypass(),
					text: [own, whom, m.m_awgserver_routing_bypass_text()].filter(Boolean).join(' '),
					action: m.m_awgserver_routing_open(),
				};
			}
		}
	});
	const href = $derived('href' in routing ? routing.href : undefined);
</script>

<Plate tone={routing.kind === 'bypass' ? 'warn' : 'info'}>
	<div class="routing">
		<div class="text">
			<b>{view.title}</b>
			{#if view.text}<p>{view.text}</p>{/if}
		</div>
		{#if href && view.action}<Button {href}>{view.action}</Button>{/if}
	</div>
</Plate>

<style>
	.routing {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 10px 16px;
	}

	.text {
		flex: 1 1 260px;
		min-width: 0;
	}

	b {
		font-weight: 500;
	}

	p {
		margin: 2px 0 0;
	}
</style>
