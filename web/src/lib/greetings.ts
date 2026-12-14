// Pool greeting disalin dari katalog locale TUI MonoHarness
// (crates/tui/locales/id.toml dan en.toml, kunci greeting_<bucket>_<i>).
// Pemilihan deterministik mengikuti algoritme TUI: rotasi harian per
// bucket tanpa RNG, seed dari tanggal sipil.

export type GreetingBucket = "pagi" | "siang" | "sore" | "malam";
export type UiLocaleResolved = "id" | "en";

export const GREETINGS: Record<
  UiLocaleResolved,
  Record<GreetingBucket, string[]>
> = {
  id: {
    pagi: [
      "Pagi! Tidurmu nyenyak semalam?",
      "Sudah sarapan belum?",
      "Pagi, kamu kelihatan siap menghadapi dunia hari ini.",
      "Sepagi ini? Ada sesuatu yang menarik?",
      "Selamat pagi! Semoga hari ini lebih baik dari kemarin.",
      "Baru bangun atau belum tidur?",
      "Pagi! Apa yang pertama kali terlintas di pikiranmu?",
      "Sudah siap menghadapi hari ini?",
      "Pagi. Jangan lupa menikmati harimu juga.",
      "Hei, senang bertemu denganmu pagi ini.",
      "Ada yang kamu nantikan hari ini?",
      "Pagi! Masih mengantuk, ya?",
      "Hari baru lagi. Cepat juga, ya?",
      "Pagi! Semoga kamu punya cukup energi hari ini.",
      "Apa kabar? Kita mulai hari ini dengan apa?",
      "Pagi. Tidak harus produktif setiap saat, kok.",
    ],
    siang: [
      "Sudah makan siang belum?",
      "Hei, bagaimana harimu sejauh ini?",
      "Sibuk sekali hari ini?",
      "Siang! Semuanya berjalan sesuai rencana?",
      "Tidak istirahat dulu?",
      "Ada sesuatu yang mengganggu pikiranmu?",
      "Siang! Senang kamu mampir.",
      "Bagaimana energimu hari ini?",
      "Lagi serius atau cuma ingin ngobrol?",
      "Hei, jangan lupa minum air.",
      "Ada kejadian menarik hari ini?",
      "Sudah separuh hari. Masih semangat?",
      "Siang! Kamu sedang mengerjakan apa?",
      "Ada kabar baik yang ingin kamu ceritakan?",
      "Hari ini terasa panjang atau justru terlalu cepat?",
      "Hei! Apa yang membawamu ke sini?",
    ],
    sore: [
      "Sudah sore saja. Bagaimana harimu?",
      "Capek nggak hari ini?",
      "Sore! Ada cerita yang ingin kamu bagikan?",
      "Hei, sudah sempat istirahat?",
      "Hari ini menyenangkan atau melelahkan?",
      "Sore! Apa yang masih kamu pikirkan?",
      "Ada rencana menarik nanti malam?",
      "Waktu berjalan cepat sekali, ya?",
      "Sore. Semoga hari ini memperlakukanmu dengan baik.",
      "Sudah melakukan sesuatu yang kamu sukai hari ini?",
      "Hei, bagaimana keadaanmu sekarang?",
      "Sore! Masih sibuk rupanya?",
      "Ada sesuatu yang membuatmu tersenyum hari ini?",
      "Sudah hampir malam. Mau ngobrol sebentar?",
      "Sore! Jangan terlalu keras pada dirimu sendiri.",
      "Kalau boleh tahu, apa bagian terbaik dari harimu?",
    ],
    malam: [
      "Belum istirahat?",
      "Malam! Masih banyak yang dipikirkan?",
      "Sudah malam. Kamu nggak capek?",
      "Hei, bagaimana harimu tadi?",
      "Belum mengantuk, rupanya.",
      "Ada yang membuatmu sulit tidur?",
      "Malam-malam begini biasanya banyak ide muncul, ya?",
      "Hari yang panjang?",
      "Ada sesuatu yang ingin kamu ceritakan sebelum tidur?",
      "Hei, masih terjaga?",
      "Malam. Apa yang sedang memenuhi pikiranmu?",
      "Lagi mengejar sesuatu atau sekadar menikmati malam?",
      "Besok masih ada waktu, lho.",
      "Malam! Kamu datang membawa pertanyaan apa kali ini?",
      "Sudah cukup beristirahat hari ini?",
      "Entah kenapa, malam selalu punya ruang untuk berpikir.",
    ],
  },
  en: {
    pagi: [
      "Morning! Sleep well?",
      "Breakfast yet?",
      "Morning — you look ready for today.",
      "Up this early? Something exciting?",
      "Good morning! May today beat yesterday.",
      "Just woke up, or never slept?",
      "Morning! First thought on your mind?",
      "Ready to face today?",
      "Morning. Don't forget to enjoy it too.",
      "Hey, good to see you this morning.",
      "Anything you're looking forward to today?",
      "Morning! Still sleepy?",
      "Another new day. That went fast, huh?",
      "Morning! Hope you've got enough energy today.",
      "How are you? Where do we start today?",
      "Morning. You don't have to be productive every second.",
    ],
    siang: [
      "Lunch yet?",
      "Hey, how's your day going so far?",
      "Busy day today?",
      "Midday! Everything on plan?",
      "No break yet?",
      "Something on your mind?",
      "Midday! Glad you stopped by.",
      "How's your energy today?",
      "Focused, or just here to chat?",
      "Hey — don't forget to drink some water.",
      "Anything interesting happen today?",
      "Half the day done. Still going strong?",
      "Midday! What are you working on?",
      "Got any good news to share?",
      "Does today feel long, or too fast?",
      "Hey! What brings you here?",
    ],
    sore: [
      "Evening already. How was your day?",
      "Tired today?",
      "Evening! Got a story to share?",
      "Hey, managed a rest yet?",
      "Was today fun, or exhausting?",
      "Evening! What's still on your mind?",
      "Any fun plans tonight?",
      "Time flies, doesn't it?",
      "Evening. Hope today treated you well.",
      "Done anything you enjoy today?",
      "Hey, how are you doing now?",
      "Evening! Still busy, I see.",
      "Anything make you smile today?",
      "Almost night. Fancy a short chat?",
      "Evening! Go easy on yourself.",
      "If I may ask — best part of your day?",
    ],
    malam: [
      "Not resting yet?",
      "Night! Still lots on your mind?",
      "It's late. Not tired?",
      "Hey, how was your day?",
      "Not sleepy yet, I see.",
      "Anything keeping you awake?",
      "Late-night thoughts arriving, as usual?",
      "Long day?",
      "Anything you want to tell me before bed?",
      "Hey, still awake?",
      "Night. What's filling your mind?",
      "Chasing something, or just enjoying the night?",
      "Tomorrow's still coming, you know.",
      "Night! What question brings you here tonight?",
      "Rested enough today?",
      "Somehow night always makes room for thinking.",
    ],
  },
};

export function bucketForHour(hour: number): GreetingBucket {
  if (hour >= 4 && hour <= 10) return "pagi";
  if (hour >= 11 && hour <= 14) return "siang";
  if (hour >= 15 && hour <= 18) return "sore";
  return "malam";
}

function daysFromCivil(y: number, m: number, d: number): number {
  const yy = m <= 2 ? y - 1 : y;
  const era = Math.floor(yy / 400);
  const yoe = yy - era * 400;
  const mp = m > 2 ? m - 3 : m + 9;
  const doy = Math.floor((153 * mp + 2) / 5) + d - 1;
  const doe = yoe * 365 + Math.floor(yoe / 4) - Math.floor(yoe / 100) + doy;
  return era * 146097 + doe - 719468;
}

const BUCKET_INDEX: Record<GreetingBucket, bigint> = {
  pagi: BigInt(0),
  siang: BigInt(1),
  sore: BigInt(2),
  malam: BigInt(3),
};

// Meniru greeting_for pada TUI: seed harian dicampur lalu modulo ukuran pool.
export function greetingForDate(
  locale: UiLocaleResolved,
  bucket: GreetingBucket,
  date: Date,
): string {
  const pool = GREETINGS[locale][bucket] ?? GREETINGS.en[bucket];
  if (!pool || pool.length === 0) return "Mono";
  const days = BigInt(
    Math.max(
      0,
      daysFromCivil(date.getFullYear(), date.getMonth() + 1, date.getDate()),
    ),
  );
  const mask = (BigInt(1) << BigInt(64)) - BigInt(1);
  const seed =
    (days ^ ((BUCKET_INDEX[bucket] * BigInt("0x2545f4914f6cdd1d")) & mask)) &
    mask;
  const mixed = (seed * BigInt("0x9e3779b97f4a7c15")) & mask;
  return pool[Number(mixed % BigInt(pool.length))];
}

export function resolveLocale(
  setting: string,
  browserLanguage: string,
): UiLocaleResolved {
  if (setting === "id" || setting === "en") return setting;
  const primary = (browserLanguage || "").toLowerCase().split(/[-_]/)[0];
  return primary === "id" ? "id" : "en";
}
