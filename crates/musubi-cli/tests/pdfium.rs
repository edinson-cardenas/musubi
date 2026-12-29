//! Pruebas con PDFium de verdad, que solo existen donde hay una biblioteca
//! fijada. Esta comprobación se compila en todas las plataformas.

#[cfg(all(windows, target_arch = "x86_64"))]
#[path = "pdfium/suite.rs"]
mod suite;

/// Las pruebas con PDFium no pueden desaparecer sin avisar.
#[test]
fn pdfium_is_tested_where_there_is_a_library() {
    #[cfg(all(windows, target_arch = "x86_64"))]
    use suite::ARE_COMPILED;
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    const ARE_COMPILED: bool = false;

    let has_library = std::env::consts::OS == "windows" && std::env::consts::ARCH == "x86_64";
    assert_eq!(ARE_COMPILED, has_library);
}
