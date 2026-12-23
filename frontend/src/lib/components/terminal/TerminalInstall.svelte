<script lang="ts">
	import { m } from '$lib/i18n';
	import { SaveError } from '$lib/components/layout';
	import { Button } from '$lib/components/ui';
	import { Terminal } from 'lucide-svelte';

	interface Props {
		installing: boolean;
		/** Почему не установился — ошибка запроса как есть. */
		error: unknown;
		oninstall: () => void;
	}

	let { installing, error, oninstall }: Props = $props();
</script>

<div class="terminal-install">
	<div class="install-icon">
		<Terminal size={48} strokeWidth={2} aria-hidden="true" />
	</div>
	<h2>{m.nav_terminal()}</h2>
	<p>{m.terminal_install_need()} <code>ttyd</code>.</p>
	<p class="hint">{m.terminal_install_hint()} <code>opkg install ttyd</code></p>
	<SaveError title={m.terminal_install_error()} {error} />
	<Button variant="primary" size="md" onclick={oninstall} loading={installing}>
		{installing ? m.terminal_installing() : m.terminal_install_button()}
	</Button>
</div>

<style>
	.terminal-install {
		display: flex;
		flex-direction: column;
		align-items: center;
		justify-content: center;
		height: 100%;
		gap: 0.5rem;
		text-align: center;
		color: var(--text-secondary);
	}
	.install-icon {
		color: var(--text-tertiary);
		margin-bottom: 0.5rem;
	}
	h2 {
		margin: 0;
		color: var(--text-primary);
	}
	.hint {
		font-size: 0.85rem;
		color: var(--text-tertiary);
	}
	code {
		background: var(--bg-tertiary);
		padding: 0.1em 0.4em;
		border-radius: 3px;
		font-size: 0.9em;
	}
</style>
