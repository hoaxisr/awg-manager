/** Годный порт: целое в min..max. Одна проверка для PortField и для запрета записи в редакторах. */
export function isValidPort(n: number | undefined, min = 1, max = 65535): boolean {
	return n !== undefined && Number.isInteger(n) && n >= min && n <= max;
}
