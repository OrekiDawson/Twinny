import { describe, expect, it } from "vitest";
import { parseWindowsUserSid } from "./file-security.js";

describe("Windows private file identity parsing", () => {
  it("reads the SID only from the second CSV column", () => {
    expect(parseWindowsUserSid('"CONTOSO\\S-1-5-32-544","S-1-5-21-123-456-789-1001"'))
      .toBe("S-1-5-21-123-456-789-1001");
  });

  it("accepts quoted usernames containing commas and escaped quotes", () => {
    expect(parseWindowsUserSid('"CONTOSO\\Doe, \u0022Jane\u0022","S-1-5-21-123-456-789-1001"'))
      .toBe("S-1-5-21-123-456-789-1001");
  });

  it("rejects a SID-shaped account name when the SID field is invalid", () => {
    expect(parseWindowsUserSid('"S-1-5-32-544","not-a-sid"')).toBeUndefined();
    expect(parseWindowsUserSid('"S-1-5-32-544"')).toBeUndefined();
  });
});
