<!-- Окна настроек поиска: «Пропускать серверы» и «Искать сервер через». -->
<script lang="ts">
	import { m } from '$lib/i18n';
	import { saveConfig, type FreeVpnConfig, type ScanRoute } from './api';
	import ScanViaEditor from './ScanViaEditor.svelte';
	import SkipServersEditor from './SkipServersEditor.svelte';

	interface Props {
		open: 'skip' | 'via' | null;
		config: FreeVpnConfig;
		routes: ScanRoute[];
		locale: string;
		onsaved: (config: FreeVpnConfig) => void;
		onerror: (error: unknown) => void;
	}

	let { open = $bindable(), config, routes, locale, onsaved, onerror }: Props = $props();

	let saving = $state(false);

	async function save(patch: Parameters<typeof saveConfig>[0]): Promise<void> {
		saving = true;
		try {
			const next = await saveConfig(patch);
			open = null;
			onsaved(next);
		} catch (e) {
			onerror(e);
		} finally {
			saving = false;
		}
	}
</script>

<SkipServersEditor
	open={open === 'skip'}
	codes={config.excludeColos}
	{locale}
	{saving}
	onsave={(excludeColos) => save({ excludeColos })}
	onclose={() => (open = null)}
/>
<ScanViaEditor
	open={open === 'via'}
	title={m.m_freevpn_via()}
	desc={m.m_freevpn_via_desc()}
	warpNote={m.m_freevpn_via_warp()}
	value={config.scanInterface ?? ''}
	{routes}
	{saving}
	onsave={(scanInterface) => save({ scanInterface })}
	onclose={() => (open = null)}
/>
