<!-- Уход со страницы с несохранёнными правками — через вопрос. -->
<script lang="ts">
	import { beforeNavigate, goto } from '$app/navigation';
	import { m } from '$lib/i18n';
	import { ConfirmModal } from '$lib/components/ui';

	let { dirty }: { dirty: boolean } = $props();

	/** Продолжение ухода, пока открыт вопрос. */
	let leave = $state.raw<(() => void) | null>(null);
	let leaving = false;

	beforeNavigate((nav) => {
		if (leaving || !dirty) return;
		// Вкладка закрывается: свой вопрос здесь невозможен, спросит браузер.
		if (nav.willUnload) return nav.cancel();
		// Правило открывается на этой же странице.
		if (!nav.to || nav.to.route.id === nav.from?.route.id) return;
		const { url } = nav.to;
		const delta = nav.type === 'popstate' ? nav.delta : undefined;
		nav.cancel();
		// «Назад» — шагом по истории: `goto` добавил бы запись, и следующее «Назад» вернуло бы сюда.
		leave = () => (delta ? history.go(delta) : void goto(url));
	});
</script>

<ConfirmModal
	open={leave !== null}
	title={m.tunnel_unsaved_title()}
	message={m.m_shoes_leave_text()}
	confirmLabel={m.tunnel_unsaved_confirm()}
	onConfirm={() => {
		leaving = true;
		leave?.();
		leave = null;
	}}
	onClose={() => (leave = null)}
/>
