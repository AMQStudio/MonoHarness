import { expect, it } from "vitest";
import { inQuietHours } from "./quietHours";

const at = (h: number, m = 0) => new Date(2026, 11, 23, h, m);

it("quiet hours go over midnight, end at their minute, and count only when they are on", () => {
  const on = { valve: { quiet_hours: true, quiet_hours_start: "22:30", quiet_hours_end: "07:00" } };
  expect([at(22, 29), at(22, 30), at(3), at(6, 59), at(7)].map((d) => inQuietHours(on, d))).toEqual([false, true, true, true, false]);
  expect(inQuietHours({ valve: { quiet_hours: true, quiet_hours_start: "12:00", quiet_hours_end: "13:00" } }, at(12, 30))).toBe(true);
  expect(inQuietHours({ valve: { quiet_hours: false } }, at(3))).toBe(false);
  expect(inQuietHours({}, at(3))).toBe(false);
});
