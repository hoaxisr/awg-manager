<!-- Подтверждение закрытия доступа: отказ ядра остаётся в окне. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import { SaveError } from '$lib/components/layout';
	import { ConfirmModal } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { Request } from '$lib/utils/request.svelte';

	interface Props {
		title: string;
		message: string;
		confirmLabel?: string;
		children?: Snippet;
		send: () => Promise<unknown>;
		/** Перечитать список: и после отказа он мог измениться без нас. */
		reload: () => Promise<void>;
		onClose: () => void;
	}

	let { title, message, confirmLabel, children, send, reload, onClose }: Props = $props();

	const request = new Request();

	async function confirm(): Promise<void> {
		if (request.busy) return;
		const done = await request.run(send);
		await reload();
		if (done) onClose();
	}
</script>

<ConfirmModal
	open
	{title}
	{message}
	confirmLabel={confirmLabel ?? m.extaccess_disconnect()}
	busy={request.busy}
	onConfirm={confirm}
	onClose={() => {
		if (!request.busy) onClose();
	}}
>
	{@render children?.()}
	<SaveError title={m.failure_not_done()} error={request.error} />
</ConfirmModal>
