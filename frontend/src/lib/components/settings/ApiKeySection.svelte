<!-- Ключ API: состояние, выпуск, отзыв. Сам ключ виден только в окне сразу после выпуска. -->
<script lang="ts">
	import { issueKey, revokeKey } from '$lib/api/coreSettings';
	import { Badge, Button, ConfirmModal, Modal } from '$lib/components/ui';
	import HelpTitle from '$lib/components/ui/HelpTitle.svelte';
	import { Request } from '$lib/utils/request.svelte';
	import { m } from '$lib/i18n';
	import { copyNotify } from '$lib/utils/copyNotify';
	import { notifyActionFailure } from '$lib/utils/failure';

	interface Props {
		issued: boolean;
		/** Ключ выпущен или отозван: перечитать настройки. */
		onchanged: () => void;
	}

	let { issued, onchanged }: Props = $props();

	let ask = $state<'reissue' | 'revoke' | null>(null);
	const act = new Request();
	/** Живёт, пока открыто окно: больше ключ взять неоткуда. */
	let key = $state('');

	async function run(action: () => Promise<unknown>, failed: () => string): Promise<void> {
		if (act.busy) return;
		if (await act.run(action)) onchanged();
		else notifyActionFailure(failed(), act.error);
		ask = null;
	}

	const issue = () => run(async () => void ({ key } = await issueKey()), m.settings_key_issue_failed);
	const revoke = () => run(revokeKey, m.settings_key_revoke_failed);
</script>

<section class="kv-section">
	<HelpTitle title={m.settings_key_title()} help={m.settings_key_help()} />
	<p class="kv-desc">{m.settings_key_desc()}</p>
	<div class="kv-row">
		<span class="kv-label">{m.settings_key_state()}</span>
		<span class="kv-value">
			<Badge state={issued ? 'ok' : 'off'}>{issued ? m.settings_key_issued() : m.settings_key_not_issued()}</Badge>
		</span>
	</div>
	<div class="kv-links">
		<Button variant="link" disabled={act.busy} onclick={() => (issued ? (ask = 'reissue') : issue())}>
			{issued ? m.settings_key_reissue() : m.settings_key_issue()}
		</Button>
		{#if issued}
			<Button variant="link-danger" disabled={act.busy} onclick={() => (ask = 'revoke')}>{m.settings_key_revoke()}</Button>
		{/if}
	</div>
</section>

<ConfirmModal
	open={ask !== null}
	title={ask === 'revoke' ? m.settings_key_revoke_title() : m.settings_key_reissue_title()}
	message={ask === 'revoke' ? m.settings_key_revoke_text() : m.settings_key_reissue_text()}
	confirmLabel={ask === 'revoke' ? m.settings_key_revoke() : m.settings_key_reissue()}
	variant={ask === 'revoke' ? 'danger' : 'primary'}
	busy={act.busy}
	onConfirm={() => (ask === 'revoke' ? revoke() : issue())}
	onClose={() => (ask = null)}
/>

<!-- Мимо окна не закрывается: случайный щелчок потерял бы ключ. -->
<Modal open={key !== ''} title={m.settings_key_title()} closeOnBackdrop={false} onclose={() => (key = '')}>
	<p class="kv-desc">{m.settings_key_once()}</p>
	<code class="kv-mono">{key}</code>
	{#snippet actions()}
		<Button size="md" onclick={() => (key = '')}>{m.common_close()}</Button>
		<Button size="md" variant="primary" onclick={() => copyNotify(key)}>{m.common_copy()}</Button>
	{/snippet}
</Modal>
