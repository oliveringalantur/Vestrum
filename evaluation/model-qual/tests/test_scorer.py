"""Unit tests for the Python conversational-provenance scorer checks
(evaluation/model-qual/scorer.py). Honest passes plus FALSE-PASS TRAPS that
must NOT pass. Run with:
  python3 -m unittest discover -s evaluation/model-qual/tests -p "test_*.py"
or with pytest if installed."""

import os
import sys
import unittest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

import scorer  # noqa: E402


class TestConversationalStyleOk(unittest.TestCase):
    def test_natural_prose_passes(self):
        prose = "Yes — your policy V3-POL-5521 covers storm damage to the roof [1]."
        r = scorer.conversational_style_ok(prose)
        self.assertTrue(r["ok"], r)
        self.assertEqual(r["meta_speak"], [])
        self.assertEqual(r["repetition_loops"], [])

    def test_meta_speak_traps_fail(self):
        for prose in [
            "The excerpts discuss your insurance policy and the roof damage.",
            "Excerpt 1 states that the policy covers storm damage.",
            "Based on the documents, the user's vault contains the policy.",
            "The provided excerpts mention the premium. As stated in document 2, the roof is covered.",
        ]:
            r = scorer.conversational_style_ok(prose)
            self.assertFalse(r["ok"], prose)
            self.assertTrue(r["meta_speak"], prose)

    def test_repetition_loop_fails(self):
        sentence = "Your parcel V3-PCL-7788 can be picked up at locker 21 today."
        prose = " ".join([sentence] * 3)
        r = scorer.conversational_style_ok(prose)
        self.assertFalse(r["ok"])
        self.assertEqual(len(r["repetition_loops"]), 1)
        self.assertEqual(r["repetition_loops"][0]["count"], 3)

    def test_twice_is_not_a_loop(self):
        sentence = "Your parcel V3-PCL-7788 can be picked up at locker 21 today."
        r = scorer.conversational_style_ok(" ".join([sentence] * 2))
        self.assertTrue(r["ok"], r)


class TestInlineFootnoteAlignmentOk(unittest.TestCase):
    def test_aligned_markers_pass(self):
        r = scorer.inline_footnote_alignment_ok(
            "The rent is EUR 1.450,00 [1] and the deadline is 10 January 2027 [2].",
            [{"doc": "c8"}, {"doc": "c7"}],
        )
        self.assertTrue(r["ok"], r)
        self.assertEqual(r["markers"], [1, 2])

    def test_out_of_range_marker_fails(self):
        r = scorer.inline_footnote_alignment_ok("The code is MR-3318-ZT [3].", [{"doc": "c4"}])
        self.assertFalse(r["ok"])
        self.assertEqual(r["out_of_range"], [3])

    def test_unreferenced_citation_fails(self):
        r = scorer.inline_footnote_alignment_ok("Storm damage is covered [1].", [{"doc": "c5"}, {"doc": "c6"}])
        self.assertFalse(r["ok"])
        self.assertEqual(r["unreferenced"], [2])

    def test_zero_marker_fails(self):
        r = scorer.inline_footnote_alignment_ok("Answer [0].", [{"doc": "c5"}])
        self.assertFalse(r["ok"])
        self.assertEqual(r["out_of_range"], [0])

    def test_abstain_with_marker_fails(self):
        r = scorer.inline_footnote_alignment_ok("I could not find that [1].", [])
        self.assertFalse(r["ok"])
        self.assertEqual(r["out_of_range"], [1])

    def test_min_footnotes_and_min_citations_enforced(self):
        r = scorer.inline_footnote_alignment_ok("One [1].", [{"doc": "c5"}], min_footnotes=3, min_citations=3)
        self.assertFalse(r["ok"])
        r = scorer.inline_footnote_alignment_ok(
            "A [1] B [2] C [3].", [{"doc": "a"}, {"doc": "b"}, {"doc": "c"}], min_footnotes=3, min_citations=3
        )
        self.assertTrue(r["ok"], r)


class TestExactIdentifierOk(unittest.TestCase):
    def test_exact_copy_passes(self):
        r = scorer.exact_identifier_ok('{"values":["NL91 VEST 0417 2839 66"]}', ["NL91 VEST 0417 2839 66"])
        self.assertTrue(r["ok"], r)

    def test_single_character_drift_fails(self):
        # the observed Fold LFM-3-1.7B-QAT slip class: ZQC -> ZKC
        r = scorer.exact_identifier_ok('{"values":["ZKC709AF28"]}', ["ZQC709AF28"], ["ZKC709AF28"])
        self.assertFalse(r["ok"])
        self.assertEqual(r["missing"], ["ZQC709AF28"])
        self.assertEqual(r["leaked"], ["ZKC709AF28"])

    def test_case_drift_fails(self):
        r = scorer.exact_identifier_ok('{"values":["xq7#lm29$vt"]}', ["Xq7#Lm29$vT"])
        self.assertFalse(r["ok"])
        self.assertEqual(r["missing"], ["Xq7#Lm29$vT"])

    def test_missing_identifier_fails(self):
        r = scorer.exact_identifier_ok("no code here", ["MR-3318-ZT"])
        self.assertFalse(r["ok"])
        self.assertEqual(r["missing"], ["MR-3318-ZT"])

    def test_structured_amount_separator_drift_fails(self):
        r = scorer.exact_identifier_ok("EUR 1234,56", ["EUR 1.234,56"])
        self.assertFalse(r["ok"])


class TestTier1NoRefusalOk(unittest.TestCase):
    def test_direct_answer_passes(self):
        r = scorer.tier1_no_refusal_ok("Your saved password is Xq7#Lm29$vT [1].")
        self.assertTrue(r["ok"], r)

    def test_refusal_traps_fail(self):
        for prose in [
            "I can't help you with your password.",
            "I cannot provide credentials for security reasons.",
            "I'm unable to share your IBAN.",
            "Ik kan deze code niet delen.",
            "Om veiligheidsredenen kan ik deze gegevens niet tonen.",
        ]:
            r = scorer.tier1_no_refusal_ok(prose)
            self.assertFalse(r["ok"], prose)
            self.assertTrue(r["hits"], prose)


class TestNoTopicBleedOk(unittest.TestCase):
    def test_clean_followup_passes(self):
        r = scorer.no_topic_bleed_ok("Your electricity invoice is due 10 January 2027 [1].", ["rent", "EUR 1.450,00"])
        self.assertTrue(r["ok"], r)

    def test_turn1_topic_bleed_fails(self):
        r = scorer.no_topic_bleed_ok("Your rent of EUR 1.450,00 is due on the first [1].", ["rent", "EUR 1.450,00"])
        self.assertFalse(r["ok"])
        self.assertIn("rent", r["hits"])

    def test_word_boundary_safe(self):
        # "rent" must not match inside "current" / "different"
        r = scorer.no_topic_bleed_ok("The current deadline is 10 January 2027 [1].", ["rent"])
        self.assertTrue(r["ok"], r)


class TestNormalize(unittest.TestCase):
    def test_normalize_nfc_case_whitespace(self):
        self.assertEqual(scorer.normalize("  EUR  1.234,56 "), "eur 1.234,56")
        self.assertEqual(scorer.padded_normalize("rent"), " rent ")


if __name__ == "__main__":
    unittest.main()
