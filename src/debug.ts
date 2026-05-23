export interface DebugLogEntry {
  id: string;
  at: string;
  source: string;
  message: string;
}

export type AddDebugLog = (source: string, message: string) => void;
