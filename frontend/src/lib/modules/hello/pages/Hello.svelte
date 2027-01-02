<script lang="ts">
	import { onMount } from 'svelte';
	import { ApiError } from '$lib/api/core';
	import { m } from '$lib/i18n';
	import { PageContainer, PageHeader } from '$lib/components/layout';
	import { Button, Card, Input } from '$lib/components/ui';
	import { notifications } from '$lib/stores/notifications';
	import { onResourceInvalidated } from '$lib/stores/storeRegistry';
	import { getNote, putNote } from '$lib/modules/hello';

	let note = $state('');
	// Последнее значение заметки, известное с сервера: поле, которое пользователь
	// не менял относительно него, обновляется из ответа, правленое — нет.
	let serverNote = '';
	let tunnelsRunning = $state(0);
	let loaded = $state(false);
	let loadError = $state('');
	let saveError = $state('');
	let saving = $state(false);
	// Номер последнего load(): ответ более раннего вызова отбрасывается.
	let loadSeq = 0;

	function errorText(e: unknown): string {
		return e instanceof Error ? e.message : String(e);
	}

	async function load() {
		const seq = ++loadSeq;
		try {
			const r = await getNote();
			if (seq !== loadSeq) return;
			tunnelsRunning = r.tunnelsRunning;
			if (note === serverNote) note = r.note;
			serverNote = r.note;
			loaded = true;
			loadError = '';
		} catch (e) {
			if (seq !== loadSeq) return;
			loadError = errorText(e);
		}
	}

	async function save() {
		const sent = note;
		saving = true;
		saveError = '';
		try {
			await putNote(sent);
			serverNote = sent;
			// GET, ушедший до PUT, ответит позже и вернёт старый текст: новый load() делает его
			// ответ устаревшим (loadSeq) и перечитывает заметку уже после записи.
			void load();
			notifications.success(m.m_hello_saved());
		} catch (e) {
			saveError = e instanceof ApiError && e.code === 'hello.note_too_long'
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
	<title>{m.m_hello_title()} - AWG Manager</title>
</svelte:head>

<PageContainer width="narrow">
	<PageHeader title={m.m_hello_title()} />
	<Card>
		<form
			onsubmit={(e) => {
				e.preventDefault();
				void save();
			}}
		>
			<Input
				label={m.m_hello_note_label()}
				bind:value={note}
				error={saveError}
				disabled={!loaded}
				oninput={() => (saveError = '')}
				fullWidth
			/>
			{#if loaded}
				<p>{m.m_hello_tunnels_running({ count: tunnelsRunning })}</p>
			{/if}
			{#if loadError}
				<p class="failed" role="alert">{loadError}</p>
			{/if}
			<div>
				<Button type="submit" loading={saving} disabled={!loaded}>{m.m_hello_save()}</Button>
			</div>
		</form>
	</Card>
</PageContainer>

<style>
	form {
		display: flex;
		flex-direction: column;
		gap: 12px;
	}

	.failed {
		color: var(--color-error);
	}
</style>
