//! Models of PDF types

use datasize::DataSize;
use prelude::Font;
use std::collections::{HashMap, HashSet};

use crate as pdf;
use crate::content::deep_clone_op;
use crate::content::{parse_ops, serialize_ops, Content, FormXObject, Matrix, Op};
use crate::error::*;
use crate::object::*;

mod prelude {
    pub use datasize::DataSize;

    pub use super::*;
    pub use crate as pdf;
    pub use crate::{font::Font, primitive::Primitive};
}

// As requested we try to not get files become too long,
// so related types get split out into their own module.

macro_rules! mods {
    ($($name:ident),*) => {
        $( mod $name; )*
        $( pub use $name::*; )*
    };
}

// too lazy to keep two sets of mod declarations and imports syncronized, so a macro it is ..
mods!(
    dest,
    form,
    graphicsstate,
    nametree,
    numbertree,
    outline,
    page,
    pagesnode,
    pattern,
    structtree,
    xobject
);

/// A `/Kids` chain deeper than this is treated as broken: 64 levels is far
/// beyond what any writer produces, and it bounds the recursion.
const MAX_KIDS_DEPTH: usize = 64;

/// The guard a name tree (7.9.6) or a number tree (7.9.7) walks its `/Kids`
/// with.
///
/// Both are trees in a well-formed file, but they are read straight out of the
/// file, and `/Kids` may point back at a node that is already being visited.
/// Without a guard that is an endless walk (and a stack overflow once the depth
/// is reached), and with a wide node it is exponential.
///
/// `seen` holds every node that has been *entered*, not just the ones on the
/// current path. A node that two parents share is rejected as well: the nodes
/// of a tree each have one parent, and walking a DAG as a tree would visit the
/// same entries twice. The depth, by contrast, is a real one — it is handed
/// down by value, so siblings each start from the level of their parent.
struct KidsWalk<'a> {
    /// What a tree of this kind is called in the error ("name tree").
    kind: &'a str,
    seen: HashSet<ObjNr>,
}

impl<'a> KidsWalk<'a> {
    fn new(kind: &'a str) -> Self {
        KidsWalk {
            kind,
            seen: HashSet::new(),
        }
    }

    /// Enter the child node `id` and return the depth left below it.
    ///
    /// The node is remembered before it is resolved, so the guard is in place
    /// before the child's own `/Kids` are looked at.
    fn enter(&mut self, id: ObjNr, depth: usize) -> Result<usize> {
        if depth == 0 {
            bail!(
                "{}: /Kids chain is deeper than {MAX_KIDS_DEPTH}",
                self.kind
            );
        }
        if !self.seen.insert(id) {
            bail!("{}: /Kids contains object {id} more than once", self.kind);
        }
        Ok(depth - 1)
    }
}

/*
use std::iter::once;
use itertools::Either;
// needs recursive types
impl PagesNode {
    pub fn pages<'a>(&'a self, resolve: &'a impl Resolve) -> impl Iterator<Item=Result<PageRc>> + 'a {
        match self {
            PagesNode::Tree(ref tree) => Either::Left(Box::new(tree.pages(resolve))),
            PagesNode::Leaf(ref page) => Either::Right(once(Ok(PageRc(page.clone()))))
        }
    }
}
*/

#[derive(Object, ObjectWrite, Debug, Clone, DataSize)]
#[pdf(Type = "Catalog?")]
pub struct Catalog {
    #[pdf(key = "Version")]
    pub version: Option<Name>,

    #[pdf(key = "Pages")]
    pub pages: PagesRc,

    #[pdf(key = "PageLabels")]
    pub page_labels: Option<NumberTree<PageLabel>>,

    #[pdf(key = "Names")]
    pub names: Option<MaybeRef<NameDictionary>>,

    #[pdf(key = "Dests")]
    pub dests: Option<MaybeRef<Dictionary>>,

    #[pdf(key = "ViewerPreferences")]
    pub viewer_preferences: Option<ViewerPreferences>,

    #[pdf(key = "PageLayout")]
    pub page_layout: Option<Name>,
  
    // PageMode: name
    #[pdf(key = "Outlines")]
    pub outlines: Option<Outlines>,
    // Threads: array
    // Lazy: an OpenAction this crate cannot decode must not make the whole
    // Catalog unreadable — the rest of the document is still fine.
    #[pdf(key = "OpenAction")]
    pub open_action: Lazy<Option<Either<Action, Dest>>>,
    // OpenAction: array or dict
    // AA: dict
    // URI: dict
    // AcroForm: dict
    #[pdf(key = "AcroForm")]
    pub forms: Option<InteractiveFormDictionary>,

    // Metadata: stream
    #[pdf(key = "Metadata")]
    pub metadata: Option<Ref<Stream<()>>>,

    // StructTreeRoot: dict — not read; `object/types/structtree.rs` still has
    // the type for anyone who wants to resolve the entry themselves.

// MarkInfo: dict
// Lang: text string
// SpiderInfo: dict
// OutputIntents: array
// PieceInfo: dict
// OCProperties: dict
// Perms: dict
// Legal: dict
// Requirements: array
// Collection: dict
// NeedsRendering: bool
}

#[derive(Object, ObjectWrite, Debug, Clone, DataSize)]
pub struct ViewerPreferences {
    #[pdf(key = "HideToolbar")]
    pub hide_toolbar: Option<bool>,

    #[pdf(key = "HideMenubar")]
    pub hide_menubar: Option<bool>,

    #[pdf(key = "HideWindowUI")]
    pub hide_window_ui: Option<bool>,

    #[pdf(key = "FitWindow")]
    pub fit_window: Option<bool>,

    #[pdf(key = "CenterWindow")]
    pub center_window: Option<bool>,

    #[pdf(key = "DisplayDocTitle")]
    pub display_doc_title: Option<bool>,

    #[pdf(key = "NonFullScreenPageMode")]
    pub non_full_screen_page_mode: Option<Name>,

    #[pdf(key = "Direction")]
    pub direction: Option<Name>,

    #[pdf(key = "ViewArea")]
    pub view_area: Option<Name>,

    #[pdf(key = "ViewClip")]
    pub view_clip: Option<Name>,

    #[pdf(key = "PrintArea")]
    pub print_area: Option<Name>,

    #[pdf(key = "PrintClip")]
    pub print_clip: Option<Name>,

    #[pdf(key = "PrintScaling")]
    pub print_scaling: Option<Name>,

    #[pdf(key = "Duplex")]
    pub duplex: Option<Name>,

    #[pdf(key = "PickTrayByPDFSize")]
    pub pick_tray_by_pdf_size: Option<bool>,

    #[pdf(key = "PrintPageRange")]
    pub print_page_range: Vec<u32>,

    #[pdf(key = "NumCopies")]
    pub num_copies: Option<u32>,
}

#[derive(Object, ObjectWrite, Debug, DataSize, Default, DeepClone, Clone)]
pub struct Resources {
    #[pdf(key = "ExtGState")]
    pub graphics_states: HashMap<Name, GraphicsStateParameters>,

    #[pdf(key = "ColorSpace")]
    pub color_spaces: HashMap<Name, ColorSpace>,

    #[pdf(key = "Pattern")]
    pub pattern: HashMap<Name, Ref<Pattern>>,

    /// `/Shading` (§8.7.4.3): name -> shading object. Kept raw on purpose: the
    /// shading types in §8.7.4.5 are plain dictionaries except the mesh ones,
    /// which are streams, so a typed map would have to model all eight and
    /// would pull every one of them in when a page is opened. `pdf_render`
    /// reads this when it meets the `sh` operator.
    #[pdf(key = "Shading")]
    pub shading: HashMap<Name, Primitive>,
    #[pdf(key = "XObject")]
    pub xobjects: HashMap<Name, Ref<XObject>>,
    // /XObject is a dictionary that map arbitrary names to XObjects
    #[pdf(key = "Font")]
    pub fonts: HashMap<Name, Lazy<Font>>,

    #[pdf(key = "Properties")]
    pub properties: HashMap<Name, MaybeRef<Dictionary>>,
}

#[derive(Object, Debug, Clone, DataSize, DeepClone, ObjectWrite)]
pub enum ActionType {
    GoTo,
    Launch,
    Thread,
    URI,
    Sound,
    Movie,
    Named,
    JavaScript,
    Other
}

#[derive(Object, Debug, Clone, DataSize, DeepClone, ObjectWrite)]
#[pdf(Type="Action?")]
pub struct Action {
    #[pdf(key="S")]
    pub s: ActionType,

    #[pdf(key="D")]
    pub d: Option<MaybeNamedDest>,

    #[pdf(key="URI")]
    pub uri: Option<PdfString>,

    /// Adobe Acrobat requires this to be a String or a reference to a Stream
    #[pdf(key="JS")]
    pub js: Option<StringOrStream>,
}

impl Action {
    pub fn new(s: ActionType) -> Self {
        Action {
            s,
            d: None,
            uri: None,
            js: None
        }
    }
}

#[derive(Debug, Clone, DataSize, DeepClone)]
pub enum StringOrStream {
    String(PdfString),
    Stream(MaybeRef<Stream<()>>)
}
impl Object for StringOrStream {
    fn from_primitive(p: Primitive, resolve: &impl Resolve) -> Result<Self> {
        let p = p.resolve(resolve)?;
        match p {
            Primitive::String(s) => Ok(StringOrStream::String(s)),
            _ => Ok(StringOrStream::Stream(MaybeRef::from_primitive(p, resolve)?))
        }
    }
}
impl ObjectWrite for StringOrStream {
    fn to_primitive(&self, update: &mut impl Updater) -> Result<Primitive> {
        match self {
            StringOrStream::String(s) => s.to_primitive(update),
            StringOrStream::Stream(s) => s.to_primitive(update)
        }
    }
}

#[derive(Object, Debug, Copy, Clone, DataSize, DeepClone, ObjectWrite)]
pub enum RenderingIntent {
    AbsoluteColorimetric,
    RelativeColorimetric,
    Saturation,
    Perceptual,
}
impl RenderingIntent {
    pub fn from_str(s: &str) -> Option<RenderingIntent> {
        match s {
            "AbsoluteColorimetric" => Some(RenderingIntent::AbsoluteColorimetric),
            "RelativeColorimetric" => Some(RenderingIntent::RelativeColorimetric),
            "Perceptual" => Some(RenderingIntent::Perceptual),
            "Saturation" => Some(RenderingIntent::Saturation),
            _ => None,
        }
    }
    pub fn to_str(self) -> &'static str {
        match self {
            RenderingIntent::AbsoluteColorimetric => "AbsoluteColorimetric",
            RenderingIntent::RelativeColorimetric => "RelativeColorimetric",
            RenderingIntent::Perceptual => "Perceptual",
            RenderingIntent::Saturation => "Saturation",
        }
    }
}

#[derive(Clone, Debug, DeepClone)]
pub enum AppearanceStreamEntry {
    Single(RcRef<FormXObject>),
    Dict(HashMap<Name, AppearanceStreamEntry>)
}
impl Object for AppearanceStreamEntry {
    fn from_primitive(p: Primitive, resolve: &impl Resolve) -> Result<Self> {
        match p.resolve(resolve)? {
            p @ Primitive::Dictionary(_) => Object::from_primitive(p, resolve).map(AppearanceStreamEntry::Dict),
            p @ Primitive::Stream(_) => Object::from_primitive(p, resolve).map(AppearanceStreamEntry::Single),
            p => Err(PdfError::UnexpectedPrimitive {expected: "Dict or Stream", found: p.get_debug_name()})
        }
    }
}
impl ObjectWrite for AppearanceStreamEntry {
    fn to_primitive(&self, update: &mut impl Updater) -> Result<Primitive> {
        match self {
            AppearanceStreamEntry::Dict(d) => d.to_primitive(update),
            AppearanceStreamEntry::Single(s) => s.to_primitive(update),
        }
    }
}
impl DataSize for AppearanceStreamEntry {
    const IS_DYNAMIC: bool = true;
    const STATIC_HEAP_SIZE: usize = std::mem::size_of::<Self>();
    fn estimate_heap_size(&self) -> usize {
        match self {
            AppearanceStreamEntry::Dict(d) => d.estimate_heap_size(),
            AppearanceStreamEntry::Single(s) => s.estimate_heap_size()
        }
    }
}

// `Counter` and `NameTreeNode` live in the `nametree` submodule (glob-imported
// above); `PageLabel` lives in the `page` submodule. Earlier copies here
// duplicated them — the `Counter` one was even case-swapped — so they were
// removed to keep a single source of truth.

#[derive(Debug, Clone, DeepClone, DataSize)]
pub enum DestView {
    // left, top, zoom
    XYZ {
        left: Option<f32>,
        top: Option<f32>,
        zoom: f32,
    },
    Fit,
    FitH {
        top: Option<f32>,
    },
    FitV {
        left: Option<f32>,
    },
    FitR(Rectangle),
    FitB,
    FitBH {
        top: Option<f32>,
    },
    FitBV {
        left: Option<f32>,
    },
}

/// There is one `NameDictionary` associated with each PDF file.
#[derive(Object, ObjectWrite, Debug, DataSize, Default)]
pub struct NameDictionary {
    #[pdf(key = "Pages")]
    pub pages: Option<NameTree<Primitive>>,

    #[pdf(key = "Dests")]
    pub dests: Option<NameTree<Option<Dest>>>,

    #[pdf(key = "AP")]
    pub ap: Option<NameTree<Primitive>>,

    #[pdf(key = "JavaScript")]
    pub javascript: Option<MaybeRef<NameTree<MaybeRef<Action>>>>,

    #[pdf(key = "Templates")]
    pub templates: Option<NameTree<Primitive>>,

    #[pdf(key = "IDS")]
    pub ids: Option<NameTree<Primitive>>,

    #[pdf(key = "URLS")]
    pub urls: Option<NameTree<Primitive>>,

    #[pdf(key = "EmbeddedFiles")]
    pub embedded_files: Option<NameTree<FileSpec>>,
    /*
    #[pdf(key="AlternativePresentations")]
    alternate_presentations: NameTree<AlternatePresentation>,
    #[pdf(key="Renditions")]
    renditions: NameTree<Rendition>,
    */
}

/* Embedded file streams can be associated with the document as a whole through
 * the EmbeddedFiles entry (PDF 1.4) in the PDF document’s name dictionary
 * (see Section 3.6.3, “Name Dictionary”).
 * The associated name tree maps name strings to file specifications that refer
 * to embedded file streams through their EF entries.
*/

#[derive(Object, ObjectWrite, Debug, Clone, DataSize, DeepClone)]
pub struct FileSpec {
    #[pdf(key = "EF")]
    pub ef: Option<Files<Ref<Stream<EmbeddedFile>>>>,
    /*
    #[pdf(key="RF")]
    rf: Option<Files<RelatedFilesArray>>,
    */
}

/// Used only as elements in `FileSpec`
#[derive(Object, ObjectWrite, Debug, Clone, DeepClone)]
pub struct Files<T> {
    #[pdf(key = "F")]
    pub f: Option<T>,
    #[pdf(key = "UF")]
    pub uf: Option<T>,
    #[pdf(key = "DOS")]
    pub dos: Option<T>,
    #[pdf(key = "Mac")]
    pub mac: Option<T>,
    #[pdf(key = "Unix")]
    pub unix: Option<T>,
}
impl<T: DataSize> DataSize for Files<T> {
    const IS_DYNAMIC: bool = T::IS_DYNAMIC;
    const STATIC_HEAP_SIZE: usize = 5 * Option::<T>::STATIC_HEAP_SIZE;

    fn estimate_heap_size(&self) -> usize {
        [&self.f, &self.uf, &self.dos, &self.mac, &self.unix]
            .into_iter()
            .filter_map(|o| o.as_ref())
            .map(|t| t.estimate_heap_size())
            .sum()
    }
}

/// PDF Embedded File Stream.
#[derive(Object, Debug, Clone, DataSize, DeepClone, ObjectWrite)]
pub struct EmbeddedFile {
    #[pdf(key = "Subtype")]
    subtype: Option<Name>,

    #[pdf(key = "Params")]
    pub params: Option<EmbeddedFileParamDict>,
}

#[derive(Object, Debug, Clone, DataSize, DeepClone, ObjectWrite)]
pub struct EmbeddedFileParamDict {
    #[pdf(key = "Size")]
    pub size: Option<i32>,

    #[pdf(key = "CreationDate")]
    creationdate: Option<Date>,

    #[pdf(key = "ModDate")]
    moddate: Option<Date>,

    #[pdf(key = "Mac")]
    mac: Option<Date>,

    #[pdf(key = "CheckSum")]
    checksum: Option<PdfString>,
}

/// ISO 32000-2:2020(E) 7.9.5 Rectangles (Pg 134)
/// specifying the lower-left x, lower-left y,
/// upper-right x, and upper-right y coordinates
/// of the rectangle, in that order. The other two
/// corners of the rectangle are then assumed to
/// have coordinates (ll x , ur y ) and
/// (ur x , ll y ).
/// Also see Table 74, key BBox definition Pg 221
/// defining top, left, bottom, right labeling
#[derive(Debug, Copy, Clone, DataSize, Default)]
pub struct Rectangle {
    pub left: f32,
    pub bottom: f32,
    pub right: f32,
    pub top: f32,
}

impl Object for Rectangle {
    fn from_primitive(p: Primitive, r: &impl Resolve) -> Result<Self> {
        let arr = p.resolve(r)?.into_array()?;
        if arr.len() != 4 {
            bail!("len != 4 {:?}", arr);
        }
        Ok(Rectangle {
            left: arr[0].as_number()?,
            bottom: arr[1].as_number()?,
            right: arr[2].as_number()?,
            top: arr[3].as_number()?,
        })
    }
}
impl ObjectWrite for Rectangle {
    fn to_primitive(&self, update: &mut impl Updater) -> Result<Primitive> {
        Primitive::array::<f32, _, _, _>(
            [self.left, self.bottom, self.right, self.top].iter(),
            update,
        )
    }
}

// Stuff from chapter 10 of the PDF 1.7 ref

#[derive(Object, ObjectWrite, Debug, DataSize)]
pub struct MarkInformation {
    // TODO no /Type
    /// indicating whether the document conforms to Tagged PDF conventions
    #[pdf(key = "Marked", default = "false")]
    pub marked: bool,
    /// Indicating the presence of structure elements that contain user properties attributes
    #[pdf(key = "UserProperties", default = "false")]
    pub user_properties: bool,
    /// Indicating the presence of tag suspects
    #[pdf(key = "Suspects", default = "false")]
    pub suspects: bool,
}

#[derive(Clone, Object, ObjectWrite, Debug, DataSize)]
pub enum Trapped {
    True,
    False,
    Unknown,
}

#[derive(Clone, Object, ObjectWrite, Debug, DataSize, Default)]
pub struct InfoDict {
    #[pdf(key = "Title")]
    pub title: Option<PdfString>,

    #[pdf(key = "Author")]
    pub author: Option<PdfString>,

    #[pdf(key = "Subject")]
    pub subject: Option<PdfString>,

    #[pdf(key = "Keywords")]
    pub keywords: Option<PdfString>,

    #[pdf(key = "Creator")]
    pub creator: Option<PdfString>,

    #[pdf(key = "Producer")]
    pub producer: Option<PdfString>,

    #[pdf(key = "CreationDate")]
    pub creation_date: Option<Date>,

    #[pdf(key = "ModDate")]
    pub mod_date: Option<Date>,

    #[pdf(key = "Trapped")]
    pub trapped: Option<Trapped>,

    /// Custom (non-standard) metadata entries
    #[pdf(other)]
    pub other: Dictionary,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_dict_custom_metadata() {
        let mut d = Dictionary::new();
        d.insert("Title", Primitive::String(PdfString::from("t")));
        d.insert("MyKey", Primitive::String(PdfString::from("v")));
        let info = InfoDict::from_primitive(Primitive::Dictionary(d), &NoResolve).unwrap();
        assert!(info.title.is_some());
        assert_eq!(info.other.len(), 1);
        assert!(info.other.get("MyKey").is_some());
        assert!(info.other.get("Title").is_none());
    }

    #[test]
    fn parse_struct_type() {
        assert!(matches!(
            StructType::from_primitive(Primitive::Name("BibEntry".into()), &NoResolve),
            Ok(StructType::BibEntry)
        ));

        let result =
            StructType::from_primitive(Primitive::Name("CustomStructType".into()), &NoResolve);
        if let Ok(StructType::Other(name)) = &result {
            assert_eq!(name, "CustomStructType");
        } else {
            panic!("Incorrect result of {:?}", &result);
        }
    }

    #[test]
    fn test_field_type() {
        assert_eq!(
            FieldType::from_primitive(Primitive::Name("Tx".into()), &NoResolve).unwrap(),
            FieldType::Text
        );
    }
}
