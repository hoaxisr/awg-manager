<script lang="ts">
	// Уход со страницы закрывает сеанс, поэтому сначала вопрос (B17).
	import { m } from '$lib/i18n';
	import { Button, Modal } from '$lib/components/ui';

	interface Props {
		onleave: () => void;
		onstay: () => void;
	}

	let { onleave, onstay }: Props = $props();
</script>

<Modal open size="sm" title={m.m_terminal_leave_title()} onclose={onstay}>
	{m.m_terminal_leave_text()}
	{#snippet actions()}
		<Button size="md" variant="primary" onclick={onstay}>{m.routing_page_stay()}</Button>
		<Button size="md" onclick={onleave}>{m.m_terminal_leave_action()}</Button>
	{/snippet}
</Modal>
