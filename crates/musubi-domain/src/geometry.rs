//! Geometría de trabajo y tamaño físico (§4.2).
//!
//! Las coordenadas de trabajo son píxeles `f32` de la imagen de trabajo de la
//! página, con origen arriba a la izquierda, `x` hacia la derecha e `y` hacia
//! abajo. El tamaño físico de la página se expresa en puntos PDF y no depende
//! de la resolución de la imagen. Todos los constructores rechazan valores no
//! finitos, por lo que un valor construido siempre es geometría finita.

/// Error de construcción de geometría.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum GeometryError {
    #[error("la geometría contiene un valor no finito")]
    NonFinite,
    #[error("el ancho y el alto deben ser positivos")]
    NonPositiveSize,
    #[error("un polígono necesita al menos 3 vértices y tiene {count}")]
    TooFewPolygonPoints { count: usize },
    #[error("el polígono sale de su caja")]
    PolygonOutsideBbox,
    #[error("el polígono no tiene área")]
    DegeneratePolygon,
    #[error("el polígono no es simple: repite vértices o sus lados se cruzan")]
    SelfIntersectingPolygon,
    #[error("un tamaño en píxeles no puede ser cero")]
    ZeroPixelSize,
    #[error("el recorte en píxeles excede el rango representable")]
    PixelOverflow,
}

fn finite(values: &[f32]) -> Result<(), GeometryError> {
    if values.iter().all(|value| value.is_finite()) {
        Ok(())
    } else {
        Err(GeometryError::NonFinite)
    }
}

/// Punto en coordenadas de trabajo.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    x: f32,
    y: f32,
}

impl Point {
    pub fn new(x: f32, y: f32) -> Result<Self, GeometryError> {
        finite(&[x, y])?;
        Ok(Self { x, y })
    }

    pub const fn x(self) -> f32 {
        self.x
    }

    pub const fn y(self) -> f32 {
        self.y
    }
}

/// Rectángulo alineado con los ejes en coordenadas de trabajo, con origen en
/// su esquina superior izquierda y área positiva.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, width: f32, height: f32) -> Result<Self, GeometryError> {
        finite(&[x, y, width, height])?;
        if width <= 0.0 || height <= 0.0 {
            return Err(GeometryError::NonPositiveSize);
        }
        finite(&[x + width, y + height])?;
        Ok(Self {
            x,
            y,
            width,
            height,
        })
    }

    pub const fn x(self) -> f32 {
        self.x
    }

    pub const fn y(self) -> f32 {
        self.y
    }

    pub const fn width(self) -> f32 {
        self.width
    }

    pub const fn height(self) -> f32 {
        self.height
    }

    pub fn right(self) -> f32 {
        self.x + self.width
    }

    pub fn bottom(self) -> f32 {
        self.y + self.height
    }

    pub fn area(self) -> f64 {
        f64::from(self.width) * f64::from(self.height)
    }

    /// Incluye los bordes.
    pub fn contains_point(self, point: Point) -> bool {
        point.x >= self.x
            && point.x <= self.right()
            && point.y >= self.y
            && point.y <= self.bottom()
    }

    pub fn contains_rect(self, other: Rect) -> bool {
        other.x >= self.x
            && other.y >= self.y
            && other.right() <= self.right()
            && other.bottom() <= self.bottom()
    }

    /// Área de la intersección; cero si solo se tocan o no se solapan.
    /// Los bordes se calculan en `f64` para que el resultado no dependa del
    /// redondeo de `x + width` en `f32`.
    pub fn intersection_area(self, other: Rect) -> f64 {
        let edges = |rect: Rect| {
            let (x, y) = (f64::from(rect.x), f64::from(rect.y));
            (x, y, x + f64::from(rect.width), y + f64::from(rect.height))
        };
        let (ax, ay, ar, ab) = edges(self);
        let (bx, by, br, bb) = edges(other);
        let width = ar.min(br) - ax.max(bx);
        let height = ab.min(bb) - ay.max(by);
        if width <= 0.0 || height <= 0.0 {
            0.0
        } else {
            width * height
        }
    }

    /// Intersección sobre unión (§4.4), en `[0, 1]`.
    pub fn iou(self, other: Rect) -> f64 {
        let intersection = self.intersection_area(other);
        let union = self.area() + other.area() - intersection;
        if union <= 0.0 {
            0.0
        } else {
            (intersection / union).clamp(0.0, 1.0)
        }
    }
}

/// Polígono simple en coordenadas de trabajo: al menos tres vértices, área
/// positiva, sin vértices repetidos y sin lados no consecutivos que se toquen.
#[derive(Debug, Clone, PartialEq)]
pub struct Polygon(Vec<Point>);

impl Polygon {
    pub fn new(points: Vec<Point>) -> Result<Self, GeometryError> {
        if points.len() < 3 {
            return Err(GeometryError::TooFewPolygonPoints {
                count: points.len(),
            });
        }
        for (index, point) in points.iter().enumerate() {
            if points[index + 1..].contains(point) {
                return Err(GeometryError::SelfIntersectingPolygon);
            }
        }
        if doubled_area(&points) == 0.0 {
            return Err(GeometryError::DegeneratePolygon);
        }
        let count = points.len();
        let edge = |index: usize| (points[index], points[(index + 1) % count]);
        for first in 0..count {
            for second in first + 1..count {
                let adjacent = second == first + 1 || (first == 0 && second == count - 1);
                if adjacent {
                    continue;
                }
                let (a, b) = edge(first);
                let (c, d) = edge(second);
                if segments_touch(a, b, c, d) {
                    return Err(GeometryError::SelfIntersectingPolygon);
                }
            }
        }
        Ok(Self(points))
    }

    pub fn points(&self) -> &[Point] {
        &self.0
    }

    /// Área del polígono en píxeles cuadrados.
    pub fn area(&self) -> f64 {
        doubled_area(&self.0).abs() / 2.0
    }
}

fn doubled_area(points: &[Point]) -> f64 {
    let count = points.len();
    (0..count)
        .map(|index| {
            let (a, b) = (points[index], points[(index + 1) % count]);
            f64::from(a.x) * f64::from(b.y) - f64::from(b.x) * f64::from(a.y)
        })
        .sum()
}

fn orientation(a: Point, b: Point, c: Point) -> f64 {
    let (ax, ay) = (f64::from(a.x), f64::from(a.y));
    (f64::from(b.x) - ax) * (f64::from(c.y) - ay) - (f64::from(b.y) - ay) * (f64::from(c.x) - ax)
}

fn on_segment(a: Point, b: Point, p: Point) -> bool {
    p.x >= a.x.min(b.x) && p.x <= a.x.max(b.x) && p.y >= a.y.min(b.y) && p.y <= a.y.max(b.y)
}

/// Los segmentos `ab` y `cd` se cruzan o se tocan.
fn segments_touch(a: Point, b: Point, c: Point, d: Point) -> bool {
    let (o1, o2) = (orientation(a, b, c), orientation(a, b, d));
    let (o3, o4) = (orientation(c, d, a), orientation(c, d, b));
    if o1 * o2 < 0.0 && o3 * o4 < 0.0 {
        return true;
    }
    (o1 == 0.0 && on_segment(a, b, c))
        || (o2 == 0.0 && on_segment(a, b, d))
        || (o3 == 0.0 && on_segment(c, d, a))
        || (o4 == 0.0 && on_segment(c, d, b))
}

/// Caja de una región o viñeta y su contorno opcional (§4.3).
#[derive(Debug, Clone, PartialEq)]
pub struct RegionGeometry {
    bbox: Rect,
    polygon: Option<Polygon>,
}

impl RegionGeometry {
    /// El contorno, si existe, debe quedar dentro de la caja.
    pub fn new(bbox: Rect, polygon: Option<Polygon>) -> Result<Self, GeometryError> {
        if let Some(polygon) = &polygon
            && !polygon
                .points()
                .iter()
                .all(|point| bbox.contains_point(*point))
        {
            return Err(GeometryError::PolygonOutsideBbox);
        }
        Ok(Self { bbox, polygon })
    }

    pub fn from_bbox(bbox: Rect) -> Self {
        Self {
            bbox,
            polygon: None,
        }
    }

    pub const fn bbox(&self) -> Rect {
        self.bbox
    }

    pub fn polygon(&self) -> Option<&Polygon> {
        self.polygon.as_ref()
    }
}

/// Lado máximo de una página, en píxeles. La ingesta no admite una mayor (§6.3) y las etapas
/// de visión no la procesan. Los lados caben exactos en `f32`, el tipo de las cajas.
pub const MAX_PAGE_SIDE: u32 = 65_536;

/// Dimensiones enteras en píxeles, ambas positivas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PixelSize {
    width: u32,
    height: u32,
}

impl PixelSize {
    pub const fn new(width: u32, height: u32) -> Result<Self, GeometryError> {
        if width == 0 || height == 0 {
            return Err(GeometryError::ZeroPixelSize);
        }
        Ok(Self { width, height })
    }

    pub const fn width(self) -> u32 {
        self.width
    }

    pub const fn height(self) -> u32 {
        self.height
    }

    pub const fn pixel_count(self) -> u64 {
        self.width as u64 * self.height as u64
    }
}

/// Posición entera de un píxel, origen arriba a la izquierda.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct PixelPoint {
    pub x: u32,
    pub y: u32,
}

/// Rectángulo entero en píxeles, por ejemplo el recorte de una máscara.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PixelRect {
    origin: PixelPoint,
    size: PixelSize,
}

impl PixelRect {
    /// Rechaza recortes cuyo extremo no cabe en `u32`.
    pub fn new(origin: PixelPoint, size: PixelSize) -> Result<Self, GeometryError> {
        origin
            .x
            .checked_add(size.width)
            .zip(origin.y.checked_add(size.height))
            .ok_or(GeometryError::PixelOverflow)?;
        Ok(Self { origin, size })
    }

    pub const fn origin(self) -> PixelPoint {
        self.origin
    }

    pub const fn size(self) -> PixelSize {
        self.size
    }

    pub fn fits_within(self, bounds: PixelSize) -> bool {
        self.origin.x + self.size.width <= bounds.width
            && self.origin.y + self.size.height <= bounds.height
    }
}

/// Tamaño físico de la página en puntos PDF (1/72 de pulgada).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhysicalSize {
    width_pt: f32,
    height_pt: f32,
}

impl PhysicalSize {
    pub fn new(width_pt: f32, height_pt: f32) -> Result<Self, GeometryError> {
        finite(&[width_pt, height_pt])?;
        if width_pt <= 0.0 || height_pt <= 0.0 {
            return Err(GeometryError::NonPositiveSize);
        }
        Ok(Self {
            width_pt,
            height_pt,
        })
    }

    pub const fn width_pt(self) -> f32 {
        self.width_pt
    }

    pub const fn height_pt(self) -> f32 {
        self.height_pt
    }
}

/// Tamaño positivo en píxeles de trabajo, por ejemplo la medida de una
/// etiqueta compuesta.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WorkSize {
    width: f32,
    height: f32,
}

impl WorkSize {
    pub fn new(width: f32, height: f32) -> Result<Self, GeometryError> {
        finite(&[width, height])?;
        if width <= 0.0 || height <= 0.0 {
            return Err(GeometryError::NonPositiveSize);
        }
        Ok(Self { width, height })
    }

    pub const fn width(self) -> f32 {
        self.width
    }

    pub const fn height(self) -> f32 {
        self.height
    }
}

/// Posición física en puntos PDF con el mismo origen superior izquierdo que
/// las coordenadas de trabajo. El adaptador de exportación invierte el eje
/// vertical si su formato lo requiere.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhysicalPoint {
    pub x_pt: f64,
    pub y_pt: f64,
}

/// Dimensiones de trabajo y tamaño físico de una página (§4.2).
///
/// La conversión se deriva por eje de ambos valores. Reducir la resolución
/// de la imagen exportada cambia `work` pero no `physical`, de modo que los
/// rótulos conservan su posición física.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageDimensions {
    work: PixelSize,
    physical: PhysicalSize,
}

impl PageDimensions {
    pub const fn new(work: PixelSize, physical: PhysicalSize) -> Self {
        Self { work, physical }
    }

    pub const fn work(self) -> PixelSize {
        self.work
    }

    pub const fn physical(self) -> PhysicalSize {
        self.physical
    }

    /// Puntos PDF por píxel de trabajo en cada eje.
    pub fn points_per_pixel(self) -> (f64, f64) {
        (
            f64::from(self.physical.width_pt) / f64::from(self.work.width),
            f64::from(self.physical.height_pt) / f64::from(self.work.height),
        )
    }

    pub fn to_physical(self, point: Point) -> PhysicalPoint {
        let (sx, sy) = self.points_per_pixel();
        PhysicalPoint {
            x_pt: f64::from(point.x) * sx,
            y_pt: f64::from(point.y) * sy,
        }
    }

    /// Área completa de la imagen de trabajo.
    pub fn work_bounds(self) -> Rect {
        Rect {
            x: 0.0,
            y: 0.0,
            width: self.work.width as f32,
            height: self.work.height as f32,
        }
    }

    pub fn contains_point(self, point: Point) -> bool {
        self.work_bounds().contains_point(point)
    }

    pub fn contains_rect(self, rect: Rect) -> bool {
        self.work_bounds().contains_rect(rect)
    }

    /// La caja y el contorno quedan dentro de la imagen de trabajo.
    pub fn contains_geometry(self, geometry: &RegionGeometry) -> bool {
        // El contorno está dentro de la caja por construcción.
        self.contains_rect(geometry.bbox)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::new(x, y, w, h).unwrap()
    }

    #[test]
    fn rejects_non_finite_and_empty_geometry() {
        assert_eq!(Point::new(f32::NAN, 0.0), Err(GeometryError::NonFinite));
        assert_eq!(
            Point::new(0.0, f32::INFINITY),
            Err(GeometryError::NonFinite)
        );
        assert_eq!(
            Point::new(f32::NEG_INFINITY, 0.0),
            Err(GeometryError::NonFinite)
        );
        assert_eq!(WorkSize::new(0.0, 1.0), Err(GeometryError::NonPositiveSize));
        assert_eq!(WorkSize::new(1.0, f32::NAN), Err(GeometryError::NonFinite));
        assert_eq!(
            Rect::new(0.0, f32::INFINITY, 1.0, 1.0),
            Err(GeometryError::NonFinite)
        );
        assert_eq!(
            Rect::new(f32::MAX, 0.0, f32::MAX, 1.0),
            Err(GeometryError::NonFinite)
        );
        assert_eq!(
            Rect::new(0.0, 0.0, 0.0, 1.0),
            Err(GeometryError::NonPositiveSize)
        );
        assert_eq!(
            Rect::new(0.0, 0.0, 1.0, -1.0),
            Err(GeometryError::NonPositiveSize)
        );
        assert_eq!(PixelSize::new(0, 10), Err(GeometryError::ZeroPixelSize));
        assert_eq!(
            PhysicalSize::new(f32::NAN, 10.0),
            Err(GeometryError::NonFinite)
        );
        assert_eq!(
            PhysicalSize::new(-1.0, 10.0),
            Err(GeometryError::NonPositiveSize)
        );
    }

    #[test]
    fn polygon_must_have_three_points_inside_its_box() {
        let points = |coords: &[(f32, f32)]| {
            coords
                .iter()
                .map(|&(x, y)| Point::new(x, y).unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            Polygon::new(points(&[(0.0, 0.0), (1.0, 1.0)])),
            Err(GeometryError::TooFewPolygonPoints { count: 2 })
        );
        let inside = Polygon::new(points(&[(10.0, 10.0), (20.0, 10.0), (15.0, 20.0)])).unwrap();
        assert!(RegionGeometry::new(rect(10.0, 10.0, 10.0, 10.0), Some(inside.clone())).is_ok());
        assert_eq!(
            RegionGeometry::new(rect(10.0, 10.0, 5.0, 10.0), Some(inside)),
            Err(GeometryError::PolygonOutsideBbox)
        );
    }

    #[test]
    fn polygons_must_be_simple_with_positive_area() {
        let polygon = |coords: &[(f32, f32)]| {
            Polygon::new(
                coords
                    .iter()
                    .map(|&(x, y)| Point::new(x, y).unwrap())
                    .collect(),
            )
        };
        let square = polygon(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)]).unwrap();
        assert_eq!(square.area(), 100.0);
        assert_eq!(
            polygon(&[(0.0, 0.0), (5.0, 5.0), (10.0, 10.0)]),
            Err(GeometryError::DegeneratePolygon)
        );
        // Lazo: los lados 0-1 y 2-3 se cruzan.
        assert_eq!(
            polygon(&[(0.0, 0.0), (10.0, 10.0), (10.0, 0.0), (0.0, 6.0)]),
            Err(GeometryError::SelfIntersectingPolygon)
        );
        assert_eq!(
            polygon(&[(0.0, 0.0), (10.0, 0.0), (0.0, 0.0), (0.0, 10.0)]),
            Err(GeometryError::SelfIntersectingPolygon)
        );
        // Un vértice que toca un lado no consecutivo.
        assert_eq!(
            polygon(&[
                (0.0, 0.0),
                (10.0, 0.0),
                (10.0, 10.0),
                (5.0, 0.0),
                (0.0, 10.0)
            ]),
            Err(GeometryError::SelfIntersectingPolygon)
        );
    }

    #[test]
    fn pixel_crops_reject_overflow_and_check_bounds() {
        let size = PixelSize::new(10, 10).unwrap();
        assert_eq!(
            PixelRect::new(PixelPoint { x: u32::MAX, y: 0 }, size),
            Err(GeometryError::PixelOverflow)
        );
        let crop = PixelRect::new(PixelPoint { x: 90, y: 0 }, size).unwrap();
        assert!(crop.fits_within(PixelSize::new(100, 10).unwrap()));
        assert!(!crop.fits_within(PixelSize::new(99, 10).unwrap()));
    }

    #[test]
    fn lowering_resolution_keeps_the_physical_position() {
        let physical = PhysicalSize::new(515.9, 728.5).unwrap();
        let full = PageDimensions::new(PixelSize::new(2150, 3035).unwrap(), physical);
        let half = PageDimensions::new(PixelSize::new(1075, 1517).unwrap(), physical);
        let at_full = full.to_physical(Point::new(1000.0, 1517.0).unwrap());
        let at_half = half.to_physical(Point::new(500.0, 758.5).unwrap());
        assert!((at_full.x_pt - at_half.x_pt).abs() < 1e-6);
        // El alto impar redondea el reescalado: la diferencia es subpíxel.
        assert!((at_full.y_pt - at_half.y_pt).abs() < 0.2);
        assert_eq!(full.physical(), half.physical());
    }

    #[test]
    fn page_bounds_include_edges_and_exclude_overflow() {
        let page = PageDimensions::new(
            PixelSize::new(100, 200).unwrap(),
            PhysicalSize::new(50.0, 100.0).unwrap(),
        );
        assert!(page.contains_rect(rect(0.0, 0.0, 100.0, 200.0)));
        assert!(!page.contains_rect(rect(-0.5, 0.0, 10.0, 10.0)));
        assert!(!page.contains_rect(rect(95.0, 0.0, 10.0, 10.0)));
        assert!(page.contains_point(Point::new(100.0, 200.0).unwrap()));
    }

    fn any_rect() -> impl Strategy<Value = Rect> {
        (
            -500.0_f32..500.0,
            -500.0_f32..500.0,
            0.5_f32..400.0,
            0.5_f32..400.0,
        )
            .prop_map(|(x, y, w, h)| rect(x, y, w, h))
    }

    proptest! {
        #[test]
        fn iou_is_symmetric_bounded_and_one_on_itself(a in any_rect(), b in any_rect()) {
            let ab = a.iou(b);
            prop_assert!((0.0..=1.0).contains(&ab));
            prop_assert_eq!(ab, b.iou(a));
            prop_assert!((a.iou(a) - 1.0).abs() < 1e-9);
            prop_assert!(a.intersection_area(b) <= a.area().min(b.area()) + 1e-6);
        }

        #[test]
        fn rect_constructor_accepts_exactly_finite_positive_boxes(
            x in any::<f32>(), y in any::<f32>(), w in any::<f32>(), h in any::<f32>()
        ) {
            let valid = [x, y, w, h].iter().all(|v| v.is_finite())
                && w > 0.0
                && h > 0.0
                && (x + w).is_finite()
                && (y + h).is_finite();
            let rect = Rect::new(x, y, w, h);
            prop_assert_eq!(rect.is_ok(), valid);
            if let Ok(rect) = rect {
                prop_assert_eq!((rect.x(), rect.y(), rect.width(), rect.height()), (x, y, w, h));
            }
        }

        #[test]
        fn point_constructor_accepts_exactly_finite_values(x in any::<f32>(), y in any::<f32>()) {
            prop_assert_eq!(Point::new(x, y).is_ok(), x.is_finite() && y.is_finite());
        }
    }
}
