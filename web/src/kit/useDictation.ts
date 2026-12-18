import { useCallback, useEffect, useRef, useState } from "react";

/** Minimal Web Speech API surface (not part of TypeScript's DOM lib). */
interface RecognitionResultEvent {
  resultIndex: number;
  results: ArrayLike<{ isFinal: boolean; 0: { transcript: string } }>;
}
interface Recognition {
  lang: string;
  interimResults: boolean;
  continuous: boolean;
  onresult: ((e: RecognitionResultEvent) => void) | null;
  onerror: ((e: { error: string }) => void) | null;
  onend: (() => void) | null;
  start: () => void;
  stop: () => void;
  abort: () => void;
}
type RecognitionCtor = new () => Recognition;

function recognitionCtor(): RecognitionCtor | null {
  if (typeof window === "undefined") return null;
  const w = window as unknown as { SpeechRecognition?: RecognitionCtor; webkitSpeechRecognition?: RecognitionCtor };
  return w.SpeechRecognition ?? w.webkitSpeechRecognition ?? null;
}

const SILENT_ERRORS = new Set(["aborted", "no-speech"]);

/**
 * Browser dictation into the composer. `onText(transcript)` receives the
 * running transcript of the current utterance (interim + final); the caller
 * merges it with the text that was in the composer when dictation started.
 * `supported` is false where the browser has no speech recognition.
 */
export function useDictation({ lang, onText, onError }: {
  lang: string;
  onText: (transcript: string) => void;
  onError: () => void;
}) {
  const [listening, setListening] = useState(false);
  const recRef = useRef<Recognition | null>(null);
  const handlers = useRef({ onText, onError });
  useEffect(() => {
    handlers.current = { onText, onError };
  });
  const supported = recognitionCtor() !== null;

  useEffect(() => () => recRef.current?.abort(), []);

  const stop = useCallback(() => recRef.current?.stop(), []);

  const start = useCallback(() => {
    const Ctor = recognitionCtor();
    if (!Ctor || recRef.current) return;
    const rec = new Ctor();
    rec.lang = lang;
    rec.interimResults = true;
    rec.continuous = false;
    rec.onresult = (e) => {
      let transcript = "";
      for (let i = 0; i < e.results.length; i += 1) transcript += e.results[i][0].transcript;
      handlers.current.onText(transcript.trim());
    };
    rec.onerror = (e) => {
      if (!SILENT_ERRORS.has(e.error)) handlers.current.onError();
    };
    rec.onend = () => {
      recRef.current = null;
      setListening(false);
    };
    recRef.current = rec;
    setListening(true);
    try {
      rec.start();
    } catch {
      recRef.current = null;
      setListening(false);
      handlers.current.onError();
    }
  }, [lang]);

  return { supported, listening, start, stop };
}
