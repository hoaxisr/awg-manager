<script lang="ts">
	import { onMount } from 'svelte';
	import { m } from '$lib/i18n';
	import { PageContainer, PageHeader } from '$lib/components/layout';
	import { Button, Card, Input } from '$lib/components/ui';
	import { onResourceInvalidated } from '$lib/stores/storeRegistry';
	import { getNote, putNote, HelloApiError } from '$lib/modules/hello';

	let note = $state('');
	let tunnelsRunning = $state(0);
	let loadError = $state('');
	let saveError = $state('');
	let saving = $state(false);

	function errorText(e: unknown): string {
		return e instanceof Error ? e.message : String(e);
	}

	async function load() {
		try {
			const r = await getNote();
			note = r.note;
			tunnelsRunning = r.tunnelsRunning;
			loadError = '';
		} catch (e) {
			loadError = errorText(e);
		}
	}

	async function save() {
		saving = true;
		saveError = '';
		try {
			await putNote(note);
		} catch (e) {
			saveError = e instanceof HelloApiError && e.code === 'hello.note_too_long'
				? m.m_hello_note_too_long()
				: errorText(e);
		} finally {
			saving = false;
		}
	}

	onMount(() => {
		void load();
		return onResourceInvalidated('hello.note', () => void load());
	});
</script>

<svelte:head>
	<title>{m.m_hello_title()}</title>
</svelte:head>

<PageContainer width="narrow">
	<PageHeader title={m.m_hello_title()} />
	<Card>
		<form
			class="flex flex-col gap-3"
			onsubmit={(e) => {
				e.preventDefault();
				void save();
			}}
		>
			<Input label={m.m_hello_note_label()} bind:value={note} error={saveError} fullWidth />
			<p>{m.m_hello_tunnels_running({ count: tunnelsRunning })}</p>
			{#if loadError}
				<p class="text-error" role="alert">{loadError}</p>
			{/if}
			<div>
				<Button type="submit" loading={saving}>{m.m_hello_save()}</Button>
			</div>
		</form>
	</Card>
</PageContainer>
