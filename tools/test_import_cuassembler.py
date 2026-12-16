"""Tests for the isolated development importer. Run with python -I -m unittest discover."""
import ast
import importlib.util
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location("importer_under_test", Path(__file__).with_name("import_cuassembler.py"))
importer = importlib.util.module_from_spec(spec)
spec.loader.exec_module(importer)


class ImportTests(unittest.TestCase):
    def decode(self, text):
        return importer.decode(ast.parse(text, mode="eval").body)

    def test_literal_grammar(self):
        self.assertEqual(self.decode("Matrix([[1, -0x10], [0, +2]])"), [[1, -16], [0, 2]])
        self.assertEqual(self.decode("CuSMVersion(80)"), 80)
        self.assertEqual(self.decode("CuInsAssemblerRepos({}, arch=CuSMVersion(86))"), {})

    def test_never_execute_code(self):
        for text in ["__import__('os').system('never')", "open('never', 'w')", "(lambda: 1)()",
                     "[x for x in range(10)]", "a.b", "1 + 2", "2**999999", "[0]*999999",
                     "Matrix([[1],[2,3]])", "CuSMVersion(value=80)", "CuInsAssemblerRepos({}, arch=75)"]:
            with self.subTest(text=text), self.assertRaises(ValueError):
                self.decode(text)

    def test_duplicate_keys_and_invalid_values(self):
        for text in ["{'a': 1, 'a': 2}", "{**{}}", "True", "1.5", "Matrix([[True]])", "Matrix([[None]])"]:
            with self.subTest(text=text), self.assertRaises(ValueError):
                self.decode(text)

    def test_depth_limit(self):
        with self.assertRaises(ValueError):
            self.decode("[" * 70 + "0" + "]" * 70)

    def test_instruction_evidence_is_paired_with_exact_code(self):
        data = b'''CuInsAssemblerRepos({'NOP': CuInsAssembler("", {
            "Arch": CuSMVersion(80), "InsKey": "NOP", "InsModiSet": {"0_NOP": 0},
            "PSol": Matrix([[0x918], [0x1000]]), "PSolFac": 1, "ValNullMat": None,
            "ErrRecords": {}, "InsRepos": [([7], ["0_NOP"], 0x7918)],
            "InsRecords": [(0x120, 0x7918, "NOP;")]})}, arch=CuSMVersion(80))'''
        result = importer.convert(data)
        evidence = result["models"][0]["evidence"][0]
        self.assertEqual(evidence["instruction"], "NOP;")
        self.assertEqual(evidence["pc"], "0x120")
        self.assertEqual(evidence["expected"], "0x7918")
        for bad in [data.replace(b'(0x120, 0x7918,', b'(0x120, 0x1234,'),
                    data.replace(b'[(0x120, 0x7918, "NOP;")]', b'[]')]:
            with self.assertRaises(ValueError):
                importer.convert(bad)

    def test_root_is_not_arbitrary_data(self):
        with self.assertRaises(ValueError):
            importer.convert(b"{}")


if __name__ == '__main__':
    unittest.main()
