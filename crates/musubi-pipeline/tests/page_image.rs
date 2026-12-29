//! Lectura acotada de la imagen de una página (S2.3; §6.3).

mod support;

use musubi_pipeline::{PageImageFailure, read_page_image};
use support::*;

const MIB: u64 = 1024 * 1024;

fn sized(width: u32, height: u32) -> PageDimensions {
    let work = PixelSize::new(width, height).unwrap();
    PageDimensions::new(work, PhysicalSize::new(500.0, 700.0).unwrap())
}

/// Proyecto cuya primera página guarda esos bytes como imagen original.
fn stored(page: PageDimensions, source: &[u8]) -> Fixture {
    fixture_with_parts(StyleGuide::default(), [page, dimensions()], source, b"otra")
}

fn first_page(fixture: &Fixture) -> Page {
    let content = fixture.project().load().unwrap().0;
    content.pages[0].page.clone()
}

fn read(fixture: &Fixture) -> Result<Vec<u8>, PipelineError> {
    read_page_image(fixture.project(), first_page(fixture).id())
}

#[track_caller]
fn assert_rejected(page: PageDimensions, source: &[u8], expected: PageImageFailure) {
    let error = read(&stored(page, source)).unwrap_err();
    assert!(
        matches!(error, PipelineError::PageImage(found) if found == expected),
        "{error}"
    );
}

/// PNG que declara esas dimensiones y ese color, y no trae ningún píxel.
fn header(width: u32, height: u32, depth: u8, color: u8) -> Vec<u8> {
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let [width, height] = [width, height].map(u32::to_be_bytes);
    let data = [&width[..], &height, &[depth, color, 0, 0, 0]].concat();
    chunk(&mut png, b"IHDR", &data);
    png
}

#[test]
fn an_imported_page_is_returned_as_it_was_stored() {
    let folder = tempfile::tempdir().unwrap();
    let input = folder.path().join("entrada");
    std::fs::create_dir(&input).unwrap();
    std::fs::write(input.join("1.png"), png(40, 60, 10)).unwrap();
    let request = ImportRequest {
        project: folder.path().join("cap01.musubi"),
        input,
        series: None,
        source_language: SourceLanguage::Japanese,
        target_language: TargetLanguage::LatinAmericanSpanish,
        from: None,
    };
    let project = import_project(&request, &CancellationToken::new())
        .unwrap()
        .project;
    let page = project.load().unwrap().0.pages[0].page.clone();
    let shown = read_page_image(&project, page.id()).unwrap();
    assert_eq!(shown, project.read_asset(page.source()).unwrap());
    let shown = image::load_from_memory_with_format(&shown, image::ImageFormat::Png).unwrap();
    assert_eq!((shown.width(), shown.height()), (40, 60));
    assert_eq!(shown.into_bytes(), [10; 40 * 60]);
}

#[test]
fn only_a_png_with_the_size_of_the_page_is_returned() {
    let page = dimensions();
    let (width, height) = (page.work().width(), page.work().height());
    let good = png(width, height, 200);
    assert_eq!(read(&stored(page, &good)).unwrap(), good);
    for (width, height) in [(width + 1, height), (width, height - 1), (height, width)] {
        assert_rejected(page, &png(width, height, 200), PageImageFailure::WrongSize);
    }
    let mut damaged = good.clone();
    damaged[20] ^= 1;
    for source in [
        &b""[..],
        b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>",
        b"\xFF\xD8\xFF\xE0",
        &good[..20],
        &damaged,
    ] {
        assert_rejected(page, source, PageImageFailure::NotPng);
    }
}

/// Un archivo de pocos bytes puede declarar una imagen enorme. El límite es el
/// de una página: 128 MiB.
#[test]
fn an_image_that_would_not_fit_decoded_is_rejected_by_its_header() {
    // 128 × 1024 × 1024 píxeles.
    let (width, height) = (8_192, 16_384);
    let fits = header(width, height, 8, 0);
    assert_eq!(read(&stored(sized(width, height), &fits)).unwrap(), fits);
    let one_bit = header(width, height, 1, 0);
    assert_eq!(
        read(&stored(sized(width, height), &one_bit)).unwrap(),
        one_bit
    );
    for (width, height, depth, color) in [
        (width, height + 1, 8, 0),
        // Gris de 16 bits.
        (width, height, 16, 0),
        // Color.
        (width, height, 8, 2),
        // Paleta de dos colores.
        (width, height, 1, 3),
        // Gris y color con transparencia.
        (width, height, 8, 4),
        (width, height, 8, 6),
        (width, height / 4 + 1, 8, 6),
        (1 << 24, 1 << 24, 8, 0),
    ] {
        let source = header(width, height, depth, color);
        assert_rejected(sized(width, height), &source, PageImageFailure::TooLarge);
    }
}

/// El tamaño registrado sale de la base. Si no se mirara antes de leer, el
/// error sería el de un recurso dañado: el archivo ocupa mucho menos.
#[test]
fn a_file_that_says_to_be_too_large_is_not_read() {
    let page = dimensions();
    let good = png(page.work().width(), page.work().height(), 200);
    let claiming = |length: u64| {
        let mut fixture = stored(page, &good);
        let page = first_page(&fixture);
        fixture.close();
        set_registered_length(&fixture.root, page.source(), length);
        fixture.reopen();
        read_page_image(fixture.project(), page.id()).unwrap_err()
    };
    let error = claiming(257 * MIB + 1);
    assert!(
        matches!(error, PipelineError::PageImage(PageImageFailure::TooLarge)),
        "{error}"
    );
    let error = claiming(257 * MIB);
    assert!(
        matches!(error, PipelineError::Store(StoreError::CorruptAsset)),
        "{error}"
    );
}

/// Cambia el tamaño registrado de un recurso, que la base no deja modificar.
fn set_registered_length(root: &Path, asset: &AssetRef, length: u64) {
    let connection = rusqlite::Connection::open(root.join(musubi_store::PROJECT_DATABASE)).unwrap();
    let trigger: String = connection
        .query_row(
            "SELECT sql FROM sqlite_schema WHERE name = 'assets_immutable_update'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    connection
        .execute_batch("DROP TRIGGER assets_immutable_update")
        .unwrap();
    let changed = connection
        .execute(
            "UPDATE assets SET byte_len = ?1 WHERE fingerprint = ?2",
            rusqlite::params![
                i64::try_from(length).unwrap(),
                asset.fingerprint.as_bytes().as_slice()
            ],
        )
        .unwrap();
    assert_eq!(changed, 1);
    connection.execute_batch(&trigger).unwrap();
}

/// Un recurso que falta es un problema del proyecto, no de su imagen.
#[test]
fn problems_of_the_project_are_not_blamed_on_the_image() {
    let page = dimensions();
    let good = png(page.work().width(), page.work().height(), 200);
    let fixture = stored(page, &good);
    let source = asset_ref_path(&fixture.root, first_page(&fixture).source());
    make_writable(&source);
    std::fs::remove_file(source).unwrap();
    let error = read(&fixture).unwrap_err();
    assert!(
        matches!(error, PipelineError::Store(StoreError::MissingAsset)),
        "{error}"
    );
    let missing = PageId::generate(&mut SequentialIdGenerator::new(1));
    let error = read_page_image(fixture.project(), missing).unwrap_err();
    assert!(
        matches!(error, PipelineError::Store(StoreError::NotFound { .. })),
        "{error}"
    );
}
