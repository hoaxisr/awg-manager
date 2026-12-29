<!-- Прокси FIRC для «Обзора»: те же статус, запись и вопрос при выключении, что на странице «Прокси». -->
<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import type { OverviewProxies } from '$lib/components/routing/proxy/overview';
	import DisableConfirm from './DisableConfirm.svelte';
	import { overviewRows } from './overviewRows';
	import { OverviewTunnels } from './overviewTunnels.svelte';
	import { FircStatusStore } from './status.svelte';
	import { barView } from './statusView';
	import { turnTunnel, type OffQuestion } from './tunnelCards';
	import { MAX_TUNNELS } from './tunnelEdit';
	import { tunnelRefusal } from './tunnelRefusal';

	let { report }: { report: (view: OverviewProxies | null) => void } = $props();

	const status = new FircStatusStore();
	const store = new OverviewTunnels();
	onMount(() => untrack(() => status.start()));

	const view = $derived(status.status?.state === 'ready' ? barView(status.status, status.daemonAnswers) : null);
	const on = $derived(!!view?.on);
	$effect(() => {
		if (on) return untrack(() => store.start());
	});

	const HREF = '/engine/firc/proxy';
	/** Под чьим выключателем крутится значок. */
	let changing = $state<string | null>(null);
	let turningOff = $state.raw<OffQuestion | null>(null);

	function turn(id: string, next: boolean) {
		const tunnel = store.tunnels?.find((t) => t.id === id);
		if (!tunnel) return;
		turningOff = turnTunnel(tunnel, store.groups, next, () => {
			changing = id;
			void store.toggle(id, next).then(() => (changing = null));
		});
	}

	$effect(() => {
		const tunnels = store.tunnels;
		if (!view?.on || !tunnels?.length) return report(null);
		const writing = store.pending.has('write');
		report({
			rows: overviewRows(tunnels, store.states, {
				changing: writing ? changing : null,
				locked: view.readonly || writing || !store.groupsRead,
			}),
			href: HREF,
			add: view.readonly || tunnels.length >= MAX_TUNNELS ? undefined : `${HREF}?add`,
			error: store.actionError === null ? undefined : tunnelRefusal(store.actionError, tunnels)?.text,
			toggle: turn,
		});
	});
</script>

<DisableConfirm asked={turningOff} onclose={() => (turningOff = null)} />
