/** Whether `now`, in the local time of this device, is in the quiet hours of the configuration. */
export function inQuietHours(config: Record<string, unknown>, now: Date): boolean {
  const valve = (config.valve ?? {}) as { quiet_hours?: unknown; quiet_hours_start?: unknown; quiet_hours_end?: unknown };
  if (valve.quiet_hours !== true) return false;
  const minutes = (value: unknown, usual: string) => {
    const [h, m = 0] = String(value ?? usual).split(":").map(Number);
    return h * 60 + m;
  };
  const start = minutes(valve.quiet_hours_start, "22:00");
  const end = minutes(valve.quiet_hours_end, "07:00");
  const at = now.getHours() * 60 + now.getMinutes();
  return start <= end ? at >= start && at < end : at >= start || at < end;
}
