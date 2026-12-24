<!-- Уход со страницы с несохранёнными правками — через вопрос. -->
<script lang="ts">
	import { beforeNavigate, goto } from '$app/navigation';
	import { m } from '$lib/i18n';
	import { ConfirmModal } from '$lib/components/ui';

	interface Props {
		dirty: boolean;
		/** Согласие уйти: правки больше не нужны. */
		ondiscard: () => void;
	}

	let { dirty, ondiscard }: Props = $props();

	/** Продолжение ухода, пока открыт вопрос. */
	let leave = $state.raw<(() => void) | null>(null);

	beforeNavigate((nav) => {
		if (!dirty) return;
		// Вкладка закрывается: свой вопрос здесь невозможен, спросит браузер.
		if (nav.type === 'leave') return nav.cancel();
		// Правило открывается на этой же странице.
		if (!nav.to || nav.to.route.id === nav.from?.route.id) return;
		const { url } = nav.to;
		const delta = nav.type === 'popstate' ? nav.delta : undefined;
		nav.cancel();
		// «Назад» — шагом по истории: `goto` добавил бы запись, и следующее «Назад» вернуло бы сюда.
		leave = () => {
			if (nav.willUnload) location.href = url.href;
			else if (delta) history.go(delta);
			else void goto(url);
		};
	});
</script>

<ConfirmModal
	open={leave !== null}
	title={m.tunnel_unsaved_title()}
	message={m.m_shoes_leave_text()}
	confirmLabel={m.tunnel_unsaved_confirm()}
	onConfirm={() => {
		ondiscard();
		leave?.();
		leave = null;
	}}
	onClose={() => (leave = null)}
/>
