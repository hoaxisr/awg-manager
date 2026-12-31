/** Отдать текст файлом. */
export function downloadText(name: string, text: string, type = 'text/plain;charset=utf-8'): void {
	const url = URL.createObjectURL(new Blob([text], { type }));
	const a = document.createElement('a');
	a.href = url;
	a.download = name;
	a.click();
	// Safari читает файл после обработчика щелчка.
	setTimeout(() => URL.revokeObjectURL(url), 10_000);
}
