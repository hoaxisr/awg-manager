<!-- Общий адрес проверки связи — под списком туннелей. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { getSettings, putChecks } from '$lib/api/coreSettings';
	import { LoadError, SaveError } from '$lib/components/layout';
	import { Input, LeaveGuard, SaveBar } from '$lib/components/ui';
	import { checkTarget } from '$lib/schemas/tunnel';
	import { onResourceInvalidated } from '$lib/stores/storeRegistry';
	import { Loaded } from '$lib/utils/loaded.svelte';
	import { Request } from '$lib/utils/request.svelte';
	import { m } from '$lib/i18n';

	const server = new Loaded(async () => (await getSettings()).checks);
	const writing = new Request();
	/** Набранное; `null` — не трогали. */
	let typed = $state<string | null>(null);

	onMount(() => {
		void server.reload();
		return onResourceInvalidated('settings', () => void server.reload());
	});

	const saved = $derived(server.data?.url ?? '');
	const value = $derived(typed ?? saved);
	const dirty = $derived(value.trim() !== saved);
	const bad = $derived(checkTarget().safeParse(value).error?.issues[0].message);

	async function save(): Promise<void> {
		const sent = value;
		if (bad || !(await writing.run(async () => server.set(await putChecks({ url: sent }))))) return;
		// Набранное во время запроса остаётся.
		if (typed === sent) typed = null;
	}

	function reset(): void {
		typed = null;
		writing.error = null;
	}
</script>

<section class="kv-section">
	<h2 class="kv-title">{m.tunnel_card_check_section()}</h2>
	<p class="kv-desc">{m.check_url_desc()}</p>
	{#if server.data}
		<form
			class="kv-fields kv-fields-narrow"
			onsubmit={(e) => {
				e.preventDefault();
				void save();
			}}
		>
			<Input id="check-url" label={m.tunnel_card_check_target()} hint={m.check_url_hint()} error={bad} fullWidth {value} oninput={(v) => (typed = v)} />
		</form>
		<SaveBar {dirty} saving={writing.busy} disabled={!!bad} onsave={() => void save()} oncancel={reset}>
			<SaveError error={writing.error} />
		</SaveBar>
	{:else if server.error}
		<LoadError title={m.check_url_load_error()} error={server.error} onretry={() => server.reload()} />
	{/if}
</section>

<LeaveGuard {dirty} text={m.settings_unsaved()} ondiscard={reset} />
