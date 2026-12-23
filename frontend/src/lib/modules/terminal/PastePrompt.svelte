<script lang="ts">
	// Вставка руками: по HTTP браузер буфер обмена странице не отдаёт, а на телефоне нет и сочетания клавиш.
	import { untrack } from 'svelte';
	import { m } from '$lib/i18n';
	import { Button, Modal } from '$lib/components/ui';

	interface Props {
		/** Уже прочитанный текст, если связь пропала до отправки. */
		initial: string;
		/** Ввод дойдёт до оболочки; иначе окно ждёт связи, текст не теряется. */
		ready: boolean;
		onsend: (text: string) => void;
		onclose: () => void;
	}

	let { initial, ready, onsend, onclose }: Props = $props();

	let text = $state(untrack(() => initial));
	const id = $props.id();
</script>

<Modal open title={m.m_terminal_paste()} {onclose}>
	<label for={id}>{m.m_terminal_paste_label()}</label>
	<!-- svelte-ignore a11y_autofocus -->
	<textarea {id} class="field-textarea" rows="6" bind:value={text} autocomplete="off" spellcheck="false" autofocus></textarea>
	{#if !ready}<p role="status">{m.m_terminal_wait_connection()}</p>{/if}
	{#snippet actions()}
		<Button size="md" onclick={onclose}>{m.common_cancel()}</Button>
		<Button size="md" variant="primary" disabled={!text || !ready} onclick={() => onsend(text)}>
			{m.m_terminal_paste_send()}
		</Button>
	{/snippet}
</Modal>

<style>
	textarea {
		font-family: var(--font-mono);
		resize: vertical;
	}

	p {
		margin: 8px 0 0;
		font-size: 12px;
		color: var(--color-text-muted);
	}
</style>
