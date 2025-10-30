use proc_macro::TokenStream;
use quote::quote;
use syn::{parse_macro_input, DeriveInput, Data, Fields, Type, PathArguments, GenericArgument, Attribute, Meta};

/// Combined macro for structs and enums - makes types generable by LLMs
/// Similar to Swift's @Generable macro from WWDC 2025
/// 
/// Features:
/// - Automatic schema generation for LLM understanding
/// - Recursive type resolution for nested structures
/// - Guide attributes for natural language constraints
/// - JSON serialization/deserialization support
/// - Type-safe generation with structural guarantees
#[proc_macro_derive(Generable, attributes(guide, constraints, example))]
#[allow(unused_variables)]
pub fn generable(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    
    // Add a clearer error message for better IDE support
    let result = match &input.data {
        Data::Struct(_) => generate_for_struct(input),
        Data::Enum(_) => generate_for_enum(input),
        Data::Union(_) => {
            return syn::Error::new_spanned(
                &input.ident,
                "Generable macro does not support unions"
            )
            .to_compile_error()
            .into();
        }
    };
    
    result
}

/// Generate implementation for structs
fn generate_for_struct(input: DeriveInput) -> TokenStream {
    let name = &input.ident;
    
    // Extract fields
    let fields = match &input.data {
        Data::Struct(data) => match &data.fields {
            Fields::Named(fields) => &fields.named,
            Fields::Unnamed(_) => panic!("Generable: Only named fields are supported for structs"),
            Fields::Unit => panic!("Generable: Unit structs are not supported"),
        },
        _ => panic!("Generable: Expected struct, but got something else"),
    };
    
    // Build field descriptions and collect sub-type method calls
    let mut sub_type_calls = Vec::new();
    let field_lines: Vec<_> = fields.iter().map(|f| {
        let field_name = &f.ident;
        let _field_type = &f.ty;
        
        // Get all metadata
        let guide = extract_guide_comment(&f.attrs);
        let constraints = extract_constraints(&f.attrs);
        let example = extract_example(&f.attrs);
        let doc = extract_doc_comment(&f.attrs);
        
        // Build comprehensive comment
        let mut comment_parts = Vec::new();
        
        if !guide.is_empty() {
            comment_parts.push(guide);
        } else if !doc.is_empty() {
            comment_parts.push(doc);
        }
        
        if let Some(c) = constraints {
            comment_parts.push(format!("constraints: {}", c));
        }
        
        if let Some(e) = example {
            comment_parts.push(format!("example: {}", e));
        }
        
        let comment_str = if comment_parts.is_empty() {
            String::new()
        } else {
            format!(" // {}", comment_parts.join(", "))
        };
        
        // Generate calls to sub-type generate_struct methods
        if let Some(sub_type) = extract_generable_type(&f.ty) {
            // Create a unique identifier for this type to use in generated code
            let type_str = quote!(#sub_type).to_string();
            
            // Only generate the recursive call - if the type doesn't have the method,
            // it will be a compile error at the use site, which is what we want
            sub_type_calls.push(quote! {
                // Try to add the sub-type schema
                {
                    let type_name = String::from(#type_str);
                    // Extract just the type name without path for deduplication
                    let simple_name = type_name.split("::").last().unwrap_or(&type_name).to_string();
                    
                    if !seen.contains(&simple_name) && depth < MAX_DEPTH {
                        seen.insert(simple_name.clone());
                        
                        // Directly call the method - this assumes the type has it
                        // If it doesn't, we'll get a compile error when using this type
                        let schema = #sub_type::generate_full_schema_with_depth(depth + 1);
                        
                        result.push_str("\n\n// Nested Type: ");
                        result.push_str(&simple_name);
                        result.push_str("\n");
                        result.push_str(&schema);
                    }
                }
            });
        }
        
        format!("  {}: {}{}", 
            field_name.as_ref().unwrap(), 
            format_type(&f.ty),
            comment_str
        )
    }).collect();
    
    let struct_desc = field_lines.join("\n");
    
    // Generate compile-time checks for ALL nested types
    let mut type_checks = Vec::new();
    let mut check_idx = 0;
    
    for f in fields {
        let field_name = &f.ident;
        let field_type = &f.ty;
        
        // Extract the actual type we need to check
        let types_to_check = extract_all_generable_types(field_type);
        
        for check_type in types_to_check {
            let const_name = syn::Ident::new(
                &format!("_VERIFY_GENERABLE_FOR_FIELD_{}_{}", 
                    field_name.as_ref().map(|n| n.to_string()).unwrap_or_else(|| "unnamed".to_string()),
                    check_idx
                ), 
                proc_macro2::Span::call_site()
            );
            check_idx += 1;
            
            type_checks.push(quote! {
                // This will fail with a clear error if the type doesn't implement Generable
                #[allow(non_upper_case_globals)]
                const #const_name: () = {
                    // These will fail if the methods don't exist
                    let _ = <#check_type>::generate_full_schema_with_depth as fn(usize) -> String;
                    let _ = <#check_type>::generate_struct as fn() -> String;
                    let _ = <#check_type>::from_llm_json as fn(&str) -> Result<#check_type, near_sdk::serde_json::Error>;
                };
            });
        }
    }
    
    // Generate the implementation
    let expanded = quote! {
        impl #name {
            // Force compile-time verification of nested types
            #(#type_checks)*
            /// Get the structure definition for LLM generation
            pub fn generate_struct() -> String {
                let mut output = String::new();
                output.push_str(&format!("Type: {}\n", stringify!(#name)));
                output.push_str("Purpose: Structured data for LLM generation\n");
                output.push_str("Fields:\n");
                output.push_str(#struct_desc);
                output
            }
            
            /// Get the complete structure with all nested types
            pub fn generate_full_schema() -> String {
                Self::generate_full_schema_with_depth(0)
            }
            
            /// Get schema with depth tracking to prevent infinite recursion
            pub fn generate_full_schema_with_depth(depth: usize) -> String {
                const MAX_DEPTH: usize = 10;
                let mut result = String::new();
                let mut seen = std::collections::HashSet::new();
                
                // Add the main type
                result.push_str(&Self::generate_struct());
                seen.insert(stringify!(#name).to_string());
                
                // Add all sub-type schemas if we haven't hit max depth
                if depth < MAX_DEPTH {
                    #(#sub_type_calls)*
                }
                
                result
            }
            
            /// Generate this type from LLM JSON response
            pub fn from_llm_json(json: &str) -> Result<Self, near_sdk::serde_json::Error> {
                near_sdk::serde_json::from_str(json)
            }
            
            /// Generate a JSON example
            pub fn generate_example() -> String {
                Self::example_json_string()
            }
            
            /// Generate example JSON with realistic data
            pub fn example_json_string() -> String {
                // Try to use custom example if available
                if let Some(example) = Self::custom_example() {
                    return example;
                }
                
                // Fall back to default if implemented
                // Try to call default() - this will only compile if Default is implemented
                if let Ok(default_instance) = (|| -> Result<Self, ()> {
                    Ok(Self::default())
                })() {
                    if let Ok(json) = near_sdk::serde_json::to_string_pretty(&default_instance) {
                        return json;
                    }
                }
                
                // Generate skeleton
                Self::generate_json_skeleton()
            }
            
            /// Custom example override (can be specialized)
            fn custom_example() -> Option<String> {
                None
            }
            
            /// Generate a JSON skeleton based on field types
            fn generate_json_skeleton() -> String {
                let mut skeleton = near_sdk::serde_json::json!({});
                // This would need field information at runtime
                near_sdk::serde_json::to_string_pretty(&skeleton).unwrap_or_else(|_| "{}".to_string())
            }
        }
    };
    
    TokenStream::from(expanded)
}

/// Generate implementation for enums
fn generate_for_enum(input: DeriveInput) -> TokenStream {
    let name = &input.ident;
    
    // Extract enum variants
    let variants = match &input.data {
        Data::Enum(data) => &data.variants,
        _ => unreachable!(),
    };
    
    // Build variant descriptions
    let variant_lines: Vec<_> = variants.iter().map(|v| {
        let variant_name = &v.ident;
        let guide = extract_guide_comment(&v.attrs);
        let doc = extract_doc_comment(&v.attrs);
        let comment = if !guide.is_empty() { guide } else { doc };
        
        // Get field info
        let field_info = match &v.fields {
            Fields::Named(fields) => {
                let field_strs: Vec<_> = fields.named.iter().map(|f| {
                    let field_name = f.ident.as_ref().unwrap();
                    let _field_type = &f.ty;
                    let field_guide = extract_guide_comment(&f.attrs);
                    let field_doc = extract_doc_comment(&f.attrs);
                    let field_comment = if !field_guide.is_empty() { field_guide } else { field_doc };
                    
                    if field_comment.is_empty() {
                        format!("{}: {}", field_name, format_type(&f.ty))
                    } else {
                        format!("{}: {} // {}", field_name, format_type(&f.ty), field_comment)
                    }
                }).collect();
                format!(" {{ {} }}", field_strs.join(", "))
            }
            Fields::Unnamed(fields) => {
                let types: Vec<_> = fields.unnamed.iter()
                    .map(|f| format_type(&f.ty))
                    .collect();
                format!("({})", types.join(", "))
            }
            Fields::Unit => String::new(),
        };
        
        let doc_str = if comment.is_empty() {
            String::new()
        } else {
            format!(" // {}", comment)
        };
        
        format!("  {}{}{}", variant_name, field_info, doc_str)
    }).collect();
    
    let enum_desc = variant_lines.join("\n");
    
    let expanded = quote! {
        impl #name {
            /// Get the enum variants for LLM generation
            pub fn generate_struct() -> String {
                format!(
                    "Type: {} (enum)\nPurpose: Enumeration for LLM generation\nVariants:\n{}",
                    stringify!(#name),
                    #enum_desc
                )
            }
            
            /// Get the complete structure with all nested types
            pub fn generate_full_schema() -> String {
                Self::generate_full_schema_with_depth(0)
            }
            
            /// Get schema with depth tracking to prevent infinite recursion
            pub fn generate_full_schema_with_depth(_depth: usize) -> String {
                // For enums, we just return the basic structure
                // as they typically don't have nested Generable types
                Self::generate_struct()
            }
            
            /// Generate this type from LLM JSON response
            pub fn from_llm_json(json: &str) -> Result<Self, near_sdk::serde_json::Error> {
                near_sdk::serde_json::from_str(json)
            }
            
            /// Generate a JSON example
            pub fn generate_example() -> String {
                Self::example_json_string()
            }
            
            /// Generate example JSON with realistic data
            pub fn example_json_string() -> String {
                // Try to use custom example if available
                if let Some(example) = Self::custom_example() {
                    return example;
                }
                
                // Fall back to default if implemented
                // Try to call default() - this will only compile if Default is implemented
                if let Ok(default_instance) = (|| -> Result<Self, ()> {
                    Ok(Self::default())
                })() {
                    if let Ok(json) = near_sdk::serde_json::to_string(&default_instance) {
                        return json;
                    }
                }
                
                // For enums, we'll return a simple string variant
                // You could enhance this to return the first variant
                format!("\"{}\"", stringify!(#name))
            }
            
            /// Custom example override (can be specialized)
            fn custom_example() -> Option<String> {
                None
            }
            
            /// Generate a JSON skeleton based on field types
            fn generate_json_skeleton() -> String {
                // For enums, return a string placeholder
                "\"<enum_variant>\"".to_string()
            }
        }
    };
    
    TokenStream::from(expanded)
}

/// Extract the guide attribute value
fn extract_guide_comment(attrs: &[Attribute]) -> String {
    attrs.iter()
        .find(|attr| attr.path().is_ident("guide"))
        .and_then(|attr| {
            if let Meta::NameValue(meta) = &attr.meta {
                if let syn::Expr::Lit(expr_lit) = &meta.value {
                    if let syn::Lit::Str(lit_str) = &expr_lit.lit {
                        return Some(lit_str.value());
                    }
                }
            }
            None
        })
        .unwrap_or_default()
}

/// Extract constraints attribute for validation rules
fn extract_constraints(attrs: &[Attribute]) -> Option<String> {
    attrs.iter()
        .find(|attr| attr.path().is_ident("constraints"))
        .and_then(|attr| {
            if let Meta::NameValue(meta) = &attr.meta {
                if let syn::Expr::Lit(expr_lit) = &meta.value {
                    if let syn::Lit::Str(lit_str) = &expr_lit.lit {
                        return Some(lit_str.value());
                    }
                }
            }
            None
        })
}

/// Extract example attribute for custom examples
fn extract_example(attrs: &[Attribute]) -> Option<String> {
    attrs.iter()
        .find(|attr| attr.path().is_ident("example"))
        .and_then(|attr| {
            if let Meta::NameValue(meta) = &attr.meta {
                if let syn::Expr::Lit(expr_lit) = &meta.value {
                    if let syn::Lit::Str(lit_str) = &expr_lit.lit {
                        return Some(lit_str.value());
                    }
                }
            }
            None
        })
}

/// Helper to extract doc comments from attributes
fn extract_doc_comment(attrs: &[Attribute]) -> String {
    attrs.iter()
        .filter(|attr| attr.path().is_ident("doc"))
        .filter_map(|attr| {
            if let Meta::NameValue(meta) = &attr.meta {
                if let syn::Expr::Lit(expr_lit) = &meta.value {
                    if let syn::Lit::Str(lit_str) = &expr_lit.lit {
                        return Some(lit_str.value().trim().to_string());
                    }
                }
            }
            None
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Extract ALL types that should have Generable (including nested in containers)
fn extract_all_generable_types(ty: &Type) -> Vec<&Type> {
    let mut types = Vec::new();
    
    match ty {
        Type::Path(type_path) => {
            if let Some(last_segment) = type_path.path.segments.last() {
                let type_name = last_segment.ident.to_string();
                
                // Skip primitive and standard types
                if !is_primitive_or_std(&type_name) {
                    types.push(ty);
                }
                
                // For containers, also check inner types
                match type_name.as_str() {
                    "Vec" | "Option" | "Box" | "Rc" | "Arc" => {
                        if let PathArguments::AngleBracketed(args) = &last_segment.arguments {
                            for arg in &args.args {
                                if let GenericArgument::Type(inner_ty) = arg {
                                    types.extend(extract_all_generable_types(inner_ty));
                                }
                            }
                        }
                    }
                    "HashMap" | "BTreeMap" => {
                        if let PathArguments::AngleBracketed(args) = &last_segment.arguments {
                            // Check both key and value types
                            for arg in &args.args {
                                if let GenericArgument::Type(inner_ty) = arg {
                                    types.extend(extract_all_generable_types(inner_ty));
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        Type::Tuple(type_tuple) => {
            for elem in &type_tuple.elems {
                types.extend(extract_all_generable_types(elem));
            }
        }
        Type::Array(type_array) => {
            types.extend(extract_all_generable_types(&type_array.elem));
        }
        Type::Slice(type_slice) => {
            types.extend(extract_all_generable_types(&type_slice.elem));
        }
        _ => {}
    }
    
    types
}

/// Extract the inner type if it might have generate_struct
fn extract_generable_type(ty: &Type) -> Option<&Type> {
    match ty {
        Type::Path(type_path) => {
            // Check if it's a known container type
            if let Some(last_segment) = type_path.path.segments.last() {
                let type_name = last_segment.ident.to_string();
                
                // For Vec, Option, etc., look at the inner type FIRST
                match type_name.as_str() {
                    "Vec" | "Option" | "Box" | "Rc" | "Arc" => {
                        if let PathArguments::AngleBracketed(args) = &last_segment.arguments {
                            if let Some(GenericArgument::Type(inner_ty)) = args.args.first() {
                                return extract_generable_type(inner_ty);
                            }
                        }
                    }
                    _ => {
                        // Only skip primitive types if they're not containers
                        if is_primitive_or_std(&type_name) {
                            return None;
                        }
                        return Some(ty);
                    }
                }
            }
        }
        _ => {}
    }
    None
}

/// Format a type for display with better readability
fn format_type(ty: &Type) -> String {
    match ty {
        Type::Path(type_path) => {
            let segments = &type_path.path.segments;
            if let Some(last_segment) = segments.last() {
                let type_name = last_segment.ident.to_string();
                
                // Handle generic types
                match &last_segment.arguments {
                    PathArguments::AngleBracketed(args) => {
                        let arg_strs: Vec<String> = args.args.iter()
                            .filter_map(|arg| {
                                match arg {
                                    GenericArgument::Type(inner_ty) => Some(format_type(inner_ty)),
                                    _ => None,
                                }
                            })
                            .collect();
                        
                        // Special formatting for common types
                        match type_name.as_str() {
                            "Vec" => format!("Vec<{}>", arg_strs.join(", ")),
                            "Option" => format!("Option<{}>", arg_strs.join(", ")),
                            "Result" => format!("Result<{}>", arg_strs.join(", ")),
                            "HashMap" => format!("HashMap<{}>", arg_strs.join(", ")),
                            "BTreeMap" => format!("BTreeMap<{}>", arg_strs.join(", ")),
                            "HashSet" => format!("HashSet<{}>", arg_strs.join(", ")),
                            "BTreeSet" => format!("BTreeSet<{}>", arg_strs.join(", ")),
                            _ => format!("{}<{}>", type_name, arg_strs.join(", ")),
                        }
                    }
                    _ => {
                        // Handle module paths
                        if segments.len() > 1 {
                            // For paths like near_sdk::AccountId, just use AccountId
                            type_name
                        } else {
                            type_name
                        }
                    }
                }
            } else {
                quote!(#ty).to_string()
            }
        }
        Type::Reference(type_ref) => {
            let inner = format_type(&type_ref.elem);
            if type_ref.mutability.is_some() {
                format!("&mut {}", inner)
            } else {
                format!("&{}", inner)
            }
        }
        Type::Slice(type_slice) => {
            format!("[{}]", format_type(&type_slice.elem))
        }
        Type::Array(type_array) => {
            let elem = format_type(&type_array.elem);
            let len = quote!(#type_array.len).to_string();
            format!("[{}; {}]", elem, len)
        }
        Type::Tuple(type_tuple) => {
            let elems: Vec<String> = type_tuple.elems.iter()
                .map(|ty| format_type(ty))
                .collect();
            format!("({})", elems.join(", "))
        }
        _ => quote!(#ty).to_string(),
    }
}

/// Check if a type name is a primitive or standard library type
fn is_primitive_or_std(name: &str) -> bool {
    matches!(name, 
        "u8" | "u16" | "u32" | "u64" | "u128" | "usize" |
        "i8" | "i16" | "i32" | "i64" | "i128" | "isize" |
        "f32" | "f64" | "bool" | "char" | "str" | "String" |
        "Vec" | "Option" | "Result" | "Box" | "Rc" | "Arc" |
        "HashMap" | "BTreeMap" | "HashSet" | "BTreeSet" |
        "PathBuf" | "Path" | "Duration" | "Instant" |
        "Value" | "AccountId" | "Balance" | "U128" | "U256" | "U64" | "U32" | "U16" | "U8" | "I128" | "I256" | "I64" | "I32" | "I16" | "I8" |
        // Common type aliases in aea-core
        "MediaHash" | "VideoHash" | "ImageHash" | "AudioHash" | "HLSDirectoryHash" | "DaoId" | "RoleId" | "TokenContractId" | "StakingId" |
        "EthereumAddress" | "ChoiceId" | "ContractId" | "Base64VecU8" | "PercentageU32" | "InboxId"
    )
}