# Test the installed Android preview

1. On the Fold, open the **Personal** Apps screen (swipe up) and search **Vestrum**. The test package is `org.vestrum.desk`.
2. Open **Vault** and confirm 96 sources in the public preview.
3. Choose **Knowledge → Passages**, enter `meeting`, and tap an excerpt. Check the highlighted text against the original transcription. Twelve of the bundled bodies contain “meeting”; the passage view caps results.
4. Ask requires a working local reader. A model file in Downloads establishes that weights are staged. A cited answer generated with networking unavailable establishes that the reader works. These are separate milestones.

If the icon is missing, from the project root on the Mac:

```sh
adb -d shell pm path org.vestrum.desk
adb -d install -r artifacts/android/Vestrum-public-preview.apk
adb -d shell am start -W -n org.vestrum.desk/.MainActivity
```

The `-d` selector targets the USB handset even when an emulator is running. Reinstallation succeeded on the SM-F976B on 7 December 2026 after the launcher initially found no package. The cause of the missing installation was not established. Keep benchmark packages under distinct IDs.
