<!-- Новая политика: только название, номер выбирает ядро. -->
<script lang="ts">
	import { goto } from '$app/navigation';
	import EditDrawer from '$lib/components/routing/EditDrawer.svelte';
	import { Input } from '$lib/components/ui';
	import Plate from '$lib/components/ui/Plate.svelte';
	import { m } from '$lib/i18n';
	import { failureText } from '$lib/utils/failure';
	import { Request } from '$lib/utils/request.svelte';
	import { createPolicy } from './api';

	let { onclose }: { onclose: () => void } = $props();

	let name = $state('');
	const request = new Request();

	async function create() {
		let made = '';
		if (await request.run(async () => (made = (await createPolicy(name.trim())).name))) await goto(`/policies/${encodeURIComponent(made)}`);
	}
</script>

<EditDrawer title={m.m_policies_new()} doneLabel={m.m_policies_create_done()} ready={!!name.trim() && !request.busy} touched={!!name} ondone={create} {onclose}>
	<Input label={m.m_policies_name()} bind:value={name} oninput={() => (request.error = null)} autofocus fullWidth />
	{#if request.error}<Plate tone="error" role="alert">{failureText(m.m_policies_create_failed(), request.error)}</Plate>{/if}
</EditDrawer>
