"""Folder name -> human-readable breed name used in the CLIP text prompts.

Folders are named `<main>` or `<main>-<sub>`. The default rule turns
`spaniel-cocker` into "cocker spaniel"; OVERRIDES covers the folders where
that rule gives a poor name (CLIP matches much better on the common name).
"""

OVERRIDES = {
    "african-wild": "African wild dog",
    "bakharwal-indian": "Bakharwal dog",
    "bluetick": "Bluetick Coonhound",
    "bouvier": "Bouvier des Flandres",
    "brabancon": "Petit Brabancon",
    "buhund-norwegian": "Norwegian Buhund",
    "bulldog-boston": "Boston Terrier",
    "bullterrier-staffordshire": "Staffordshire Bull Terrier",
    "cattledog-australian": "Australian Cattle Dog",
    "chippiparai-indian": "Chippiparai",
    "chow": "Chow Chow",
    "clumber": "Clumber Spaniel",
    "collie": "Rough Collie",
    "coonhound": "Black and Tan Coonhound",
    "corgi": "Welsh Corgi",
    "corgi-cardigan": "Cardigan Welsh Corgi",
    "cotondetulear": "Coton de Tulear",
    "dane-great": "Great Dane",
    "danishswedish-farmdog": "Danish-Swedish Farmdog",
    "deerhound-scottish": "Scottish Deerhound",
    "dhole": "dhole",
    "doberman": "Dobermann",
    "elkhound-norwegian": "Norwegian Elkhound",
    "entlebucher": "Entlebucher Mountain Dog",
    "eskimo": "American Eskimo Dog",
    "finnish-lapphund": "Finnish Lapphund",
    "frise-bichon": "Bichon Frise",
    "gaddi-indian": "Gaddi Kutta",
    "german-shepherd": "German Shepherd",
    "australian-kelpie": "Australian Kelpie",
    "australian-shepherd": "Australian Shepherd",
    "greyhound-indian": "Rampur Greyhound",
    "groenendael": "Groenendael Belgian Shepherd",
    "hound-blood": "Bloodhound",
    "hound-english": "English Foxhound",
    "hound-walker": "Treeing Walker Coonhound",
    "husky": "Siberian Husky",
    "kelpie": "Australian Kelpie",
    "kombai": "Kombai dog",
    "labradoodle": "Labradoodle",
    "labrador": "Labrador Retriever",
    "leonberg": "Leonberger",
    "lhasa": "Lhasa Apso",
    "lundehund-norwegian": "Norwegian Lundehund",
    "malamute": "Alaskan Malamute",
    "malinois": "Belgian Malinois",
    "mastiff-bull": "Bullmastiff",
    "mastiff-indian": "Indian Mastiff",
    "mexicanhairless": "Xoloitzcuintli Mexican Hairless Dog",
    "mountain-bernese": "Bernese Mountain Dog",
    "mountain-swiss": "Greater Swiss Mountain Dog",
    "mudhol-indian": "Mudhol Hound",
    "ovcharka-caucasian": "Caucasian Shepherd Dog",
    "pariah-indian": "Indian Pariah Dog",
    "pekinese": "Pekingese",
    "pinscher": "German Pinscher",
    "pitbull": "American Pit Bull Terrier",
    "pointer-german": "German Shorthaired Pointer",
    "pointer-germanlonghair": "German Longhaired Pointer",
    "pembroke": "Pembroke Welsh Corgi",
    "pyrenees": "Great Pyrenees",
    "rajapalayam-indian": "Rajapalayam dog",
    "redbone": "Redbone Coonhound",
    "retriever-chesapeake": "Chesapeake Bay Retriever",
    "retriever-curly": "Curly-coated Retriever",
    "retriever-flatcoated": "Flat-coated Retriever",
    "ridgeback-rhodesian": "Rhodesian Ridgeback",
    "rough-collie": "Rough Collie",
    "schnauzer": "Standard Schnauzer",
    "segugio-italian": "Segugio Italiano",
    "sharpei": "Shar Pei",
    "sheepdog-english": "Old English Sheepdog",
    "sheepdog-indian": "Indian sheepdog",
    "sheepdog-shetland": "Shetland Sheepdog",
    "shiba": "Shiba Inu",
    "shihtzu": "Shih Tzu",
    "spaniel-blenheim": "Blenheim Cavalier King Charles Spaniel",
    "spaniel-brittany": "Brittany Spaniel",
    "spaniel-irish": "Irish Water Spaniel",
    "spaniel-japanese": "Japanese Chin",
    "spaniel-welsh": "Welsh Springer Spaniel",
    "springer-english": "English Springer Spaniel",
    "stbernard": "Saint Bernard",
    "terrier-american": "American Staffordshire Terrier",
    "terrier-dandie": "Dandie Dinmont Terrier",
    "terrier-kerryblue": "Kerry Blue Terrier",
    "terrier-russell": "Jack Russell Terrier",
    "terrier-westhighland": "West Highland White Terrier",
    "terrier-wheaten": "Soft-coated Wheaten Terrier",
    "tervuren": "Belgian Tervuren",
    "waterdog-spanish": "Spanish Water Dog",
}

# Folders that hold the same breed (or breeds a photo can't tell apart, like
# poodle sizes). A prediction anywhere in the folder's group counts as a match.
EQUIVALENT_GROUPS = [
    {"bulldog-boston", "terrier-boston"},
    {"collie", "rough-collie"},
    {"corgi", "pembroke", "corgi-cardigan"},
    {"kelpie", "australian-kelpie"},
    {"poodle-medium", "poodle-miniature", "poodle-standard", "poodle-toy"},
]

# Folders that are not a single breed: only the "is this a dog at all" check runs.
SKIP_BREED_CHECK = {"mix"}

# Extra labels so CLIP has somewhere to put photos that are not a dog.
NON_DOG_LABELS = {
    "__person": "a person",
    "__cat": "a cat",
    "__other_animal": "an animal that is not a dog",
    "__drawing": "a drawing or cartoon",
    "__object": "an object with no animals",
}


def display_name(folder: str) -> str:
    if folder in OVERRIDES:
        return OVERRIDES[folder]
    parts = folder.split("-")
    if len(parts) == 2:
        return f"{parts[1]} {parts[0]}"
    return folder


def group_of(folder: str) -> set:
    for g in EQUIVALENT_GROUPS:
        if folder in g:
            return g
    return {folder}
