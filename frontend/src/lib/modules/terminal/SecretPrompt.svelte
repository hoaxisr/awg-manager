<script lang="ts">
	// Вопрос о логине или пароле оболочки (B34). Введённое отдаётся только в `onanswer`.
	import { m } from '$lib/i18n';
	import { Button, Input, Modal } from '$lib/components/ui';
	import { focusInside } from './focus';
	import type { SecretKind } from './prefs';

	interface Props {
		kind: SecretKind;
		/** `null` — отказ. */
		onanswer: (value: string | null) => void;
	}

	let { kind, onanswer }: Props = $props();

	const password = $derived(kind === 'password');
	let value = $state('');

	function submit() {
		if (value) onanswer(value);
	}
</script>

<Modal
	open
	size="sm"
	title={password ? m.m_terminal_enter_password() : m.m_terminal_enter_login()}
	onclose={() => onanswer(null)}
>
	<form
		use:focusInside
		onsubmit={(e) => {
			e.preventDefault();
			submit();
		}}
	>
		<!-- new-password: браузер не подставит сюда пароль от панели. -->
		<Input
			type={password ? 'password' : 'text'}
			label={password ? m.m_terminal_password() : m.m_terminal_login()}
			hint={m.m_terminal_secret_hint()}
			bind:value
			autocomplete={password ? 'new-password' : 'off'}
			spellcheck={false}
			fullWidth
		/>
	</form>
	{#snippet actions()}
		<Button size="md" onclick={() => onanswer(null)}>{m.common_cancel()}</Button>
		<Button size="md" variant="primary" disabled={!value} onclick={submit}>{m.m_terminal_enter()}</Button>
	{/snippet}
</Modal>
