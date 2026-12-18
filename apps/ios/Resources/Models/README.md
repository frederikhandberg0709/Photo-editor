# Core ML models

The **Compile Core ML Models** build phase compiles every `*.mlmodel` / `*.mlpackage` in this
folder into the app bundle as `<name>.mlmodelc` (`xcrun coremlcompiler`), so dropping a model
here is all it takes — no Xcode project change.

## License-plate detector

`AppleNeuralDetector` loads **`LicensePlateDetector.mlmodelc`** with
`MLModelConfiguration.computeUnits = .all` (Apple Neural Engine first) and runs it through
Vision's `VNCoreMLRequest`. Any Vision-compatible object detector works, e.g. a
**Create ML → Object Detection** model (free with Xcode) trained on plate photos:

- File name: `LicensePlateDetector.mlmodel` (or `.mlpackage`).
- Output: `VNRecognizedObjectObservation`s. A single-class model may use any label; a
  multi-class model must label plates with something containing `plate`, `licen…` or `number`.
- Version: the model's *Version* metadata (`MLModelDescription.metadata[.versionString]`) becomes
  the detector version (`coreml-<version>`), so `photo-core` re-runs detection on cached photos
  when the model changes.

Only bundle a model whose license allows redistribution in the app.

Without a model the app still finds plates on device: Vision's text detector looks for short
upper-case alphanumeric strings with a digit on a plate-shaped box, grown to the enclosing plate
rectangle (detector version `vision-text-1`).
