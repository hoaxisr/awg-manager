<!-- «Искать сервер через»: подключение роутера, через которое идёт поиск. -->
<script lang="ts">
	import { untrack } from 'svelte';
	import { m } from '$lib/i18n';
	import { Button, Dropdown } from '$lib/components/ui';
	import DraftDrawer from './DraftDrawer.svelte';
	import type { ScanRoute } from './api';
	import { scanViaLabel } from './scanVia';

	interface Props {
		open: boolean;
		/** Имя в ядре; пусто — основное подключение. */
		value: string;
		routes: ScanRoute[];
		saving: boolean;
		onsave: (value: string) => void;
		onclose: () => void;
	}

	let { open, value, routes, saving, onsave, onclose }: Props = $props();

	// Правится копия, снятая при открытии: перечитывание настроек выбор не затирает.
	let initial = $state('');
	let draft = $state('');

	const shown = $derived(open);
	$effect.pre(() => {
		if (!shown) return;
		untrack(() => {
			initial = draft = value;
		});
	});

	const options = $derived.by(() => {
		const names = ['', ...routes.map((r) => r.name)];
		// Выбранное, которого в списке нет, остаётся видимым.
		if (!names.includes(draft)) names.push(draft);
		return names.map((name) => ({ value: name, label: scanViaLabel(name, routes) }));
	});
	const warp = $derived(routes.some((r) => r.name === draft && r.kind === 'warp'));
</script>

<DraftDrawer {open} title={m.m_freevpn_via()} dirty={draft !== initial} {saving} onsave={() => onsave(draft)} {onclose}>
	<p class="kv-muted">{m.m_freevpn_via_desc()}</p>
	<Dropdown label={m.m_freevpn_group_connection()} value={draft} {options} disabled={saving} fullWidth onchange={(v) => (draft = v)} />
	{#if warp}
		<p class="kv-muted">{m.m_freevpn_via_warp()}</p>
	{/if}
</DraftDrawer>
