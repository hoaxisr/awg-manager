<!-- Согласие на перезапуск прокси: соединения через него оборвутся. Обратимо — кнопка не красная. -->
<script lang="ts">
	import { ConfirmModal } from '$lib/components/ui';
	import { m } from '$lib/i18n';

	interface Props {
		/** Что выполнить после согласия; `null` — окно закрыто. */
		action: (() => void) | null;
		onclose: () => void;
	}

	let { action, onclose }: Props = $props();
</script>

<ConfirmModal
	open={action !== null}
	title={m.m_firc_restart_title()}
	message={m.m_firc_restart_text()}
	confirmLabel={m.m_proxy_restart()}
	variant="primary"
	onConfirm={() => {
		const go = action!;
		onclose();
		go();
	}}
	onClose={onclose}
/>
