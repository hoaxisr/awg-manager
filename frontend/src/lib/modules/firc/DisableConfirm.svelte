<!-- Выключить прокси, через который идут группы: называем их. Обратимо — кнопка не красная. -->
<script lang="ts">
	import { ConfirmModal } from '$lib/components/ui';
	import { m } from '$lib/i18n';

	interface Props {
		/** Что ждёт согласия; `null` — окно закрыто. */
		asked: { name: string; groups: string; off: () => void } | null;
		onclose: () => void;
	}

	let { asked, onclose }: Props = $props();
</script>

<ConfirmModal
	open={asked !== null}
	title={m.m_firc_proxy_off_title({ name: asked?.name ?? '' })}
	message={m.m_firc_proxy_off_used({ groups: asked?.groups ?? '' })}
	confirmLabel={m.m_firc_proxy_off_do()}
	variant="primary"
	onConfirm={() => {
		const { off } = asked!;
		onclose();
		off();
	}}
	onClose={onclose}
/>
