<!-- Состояние туннеля роутера и то, что с ним можно сделать: сам он включается в Keenetic. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { listPublications } from '$lib/api/externalAccess';
	import { Badge, Button, KvRow } from '$lib/components/ui';
	import type { RouterTunnel } from '$lib/api/routerTunnels';
	import TunnelSpeedModal from '$lib/components/tunnels/speed/TunnelSpeedModal.svelte';
	import { handshakeText } from '$lib/components/tunnels/sections/awgRows';
	import { routerTraffic } from '$lib/components/tunnels/sections/routerRows';
	import { routerUrl } from '$lib/utils/keendns';
	import { Loaded } from '$lib/utils/loaded.svelte';
	import { checkLink } from '$lib/utils/tunnelActions';
	import { badgeState, stateStatus } from '$lib/utils/tunnelState';
	import { m } from '$lib/i18n';

	let { tunnel: t }: { tunnel: RouterTunnel } = $props();

	let checking = $state(false);
	let measuring = $state(false);

	const names = new Loaded(listPublications);
	onMount(() => void names.reload());
	/** До ответа ссылки нет; без него — по адресу панели. */
	const router = $derived(names.data || names.error ? routerUrl(location.hostname, names.data?.keendns.name) : null);

	const st = $derived(stateStatus(t.state));

	async function check(): Promise<void> {
		checking = true;
		await checkLink(t, 'router-tunnels');
		checking = false;
	}
</script>

<section class="kv-section" aria-label={m.tunnels_col_state()}>
	<h2 class="kv-title">{m.tunnels_col_state()}</h2>
	<KvRow label={m.tunnels_col_state()}><Badge state={badgeState(st.tone)} size="md">{st.text()}</Badge></KvRow>
	<KvRow label={m.tunnels_col_handshake()} value={handshakeText(t.handshake)} />
	<KvRow label={m.tunnels_col_traffic()} value={routerTraffic(t)} />
	<KvRow label={m.router_card_server()} value={t.endpoint || '—'} />
	<KvRow label={m.router_card_iface()} value={t.id} />

	<div class="kv-links">
		{#if t.state !== 'stopped'}
			<Button variant="link" disabled={checking} onclick={() => void check()}>{m.tunnels_menu_check()}</Button>
			<Button variant="link" onclick={() => (measuring = true)}>{m.tunnels_menu_speed()}</Button>
		{/if}
		{#if router}<a class="kv-link" href={router} target="_blank" rel="noopener">{m.router_card_open()}</a>{/if}
	</div>
</section>

{#if measuring}
	<TunnelSpeedModal tunnel={t} owner="router-tunnels" onclose={() => (measuring = false)} />
{/if}
