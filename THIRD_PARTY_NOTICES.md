# Third-party notices

The SASS feature parser, control-code codec and encoding-model evaluator are based on CuAssembler concepts and implementation behavior. The optional local model importer reads CuAssembler databases without executing their serialization. The small NOP/MOV regression models in `crates/nvsasm-cli/tests/fixtures/sm80-mini.json` are derived from the SM80 database under the same MIT notice; no reference instruction words are included in that fixture. Reference revision: `96a9f72baf00f40b9b299653fcef8d3e2b4a3d49`.

CuAssembler's applicable notice follows. This does not relicense bundled NVIDIA helper headers or third-party datasets, which have not been copied into this project. Rust dependency licenses are recorded in their packages and `Cargo.lock` pins the selected versions. This workspace is private (`publish = false`).

## CuAssembler — MIT

Copyright © 2019-2022 <copyright cloudcores>

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the “Software”), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED “AS IS”, WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
