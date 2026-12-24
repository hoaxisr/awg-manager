<script lang="ts">
	// Вопрос о логине или пароле оболочки (B34). Введённое отдаётся только в `onanswer`.
	import { m } from '$lib/i18n';
	import { Button, Input, Modal } from '$lib/components/ui';
	import type { SecretKind } from './prefs';

	interface Props {
		kind: SecretKind;
		/** Ввод дойдёт до оболочки; иначе окно ждёт связи, введённое не теряется. */
		ready: boolean;
		/** `null` — отказ. */
		onanswer: (value: string | null) => void;
	}

	let { kind, ready, onanswer }: Props = $props();

	const password = $derived(kind === 'password');
	let value = $state('');

	function submit() {
		if (value && ready) onanswer(value);
	}
</script>

<Modal
	open
	size="sm"
	title={password ? m.m_terminal_enter_password() : m.m_terminal_enter_login()}
	onclose={() => onanswer(null)}
>
	<form
		onsubmit={(e) => {
			e.preventDefault();
			submit();
		}}
	>
		<!-- new-password: браузер не подставит сюда пароль от панели. -->
		<Input
			type={password ? 'password' : 'text'}
			label={password ? m.m_terminal_password() : m.m_terminal_login()}
			hint={ready ? m.m_terminal_secret_hint() : m.m_terminal_wait_connection()}
			bind:value
			autocomplete={password ? 'new-password' : 'off'}
			spellcheck={false}
			autofocus
			fullWidth
		/>
	</form>
	{#snippet actions()}
		<Button size="md" onclick={() => onanswer(null)}>{m.common_cancel()}</Button>
		<Button size="md" variant="primary" disabled={!value || !ready} onclick={submit}>{m.m_terminal_enter()}</Button>
	{/snippet}
</Modal>
